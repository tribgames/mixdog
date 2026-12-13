//! `glob`: files whose paths match gitignore-style patterns, ranked by mtime or natural order.

use super::*;

const GLOB_SPEC: &str = include_str!("../specs/glob.json");
const GLOB_DEFAULT_LIMIT: usize = 250;
const GLOB_MAX_PATTERNS: usize = 10;
pub(in crate::fs) const GLOB_ACCUM_CAP: usize = 50_000;

/// Gitignore-style globs (`!` excludes) in the order given: the last glob that matches a path decides it, as rg's later
/// glob wins; a path no glob matches is kept only when there is no positive glob.
struct OrderedGlobs {
    rules: Vec<(GlobMatcher, bool)>,
    any_include: bool,
    max_depth: Option<usize>,
}

impl OrderedGlobs {
    fn keeps(&self, relative: &str) -> bool {
        self.rules.iter().rev().find(|(glob, _)| glob.is_match(relative)).map_or(!self.any_include, |(_, negated)| !negated)
    }
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn compile_globs(patterns: &[String]) -> Result<OrderedGlobs, ToolError> {
    let mut rules = Vec::with_capacity(patterns.len());
    let mut any_include = false;
    let mut max_depth: Option<usize> = Some(0);
    for raw in patterns {
        let (neg, body) = match raw.strip_prefix('!') {
            Some(rest) => (true, rest),
            None => (false, raw.as_str()),
        };
        // On POSIX a backslash is a glob escape; `canonical_glob_slashes` already made it a separator on Windows.
        let trimmed = body.trim();
        // A leading `/` or `./` anchors the glob at the walk root.
        let anchored = trimmed.starts_with('/') || trimmed.starts_with("./");
        let mut p = strip_dot_slash(trimmed).trim_start_matches('/').to_owned();
        if p.ends_with('/') {
            p.push_str("**");
        }
        if !anchored && !p.contains('/') {
            p = format!("**/{p}");
        }
        let glob: Glob = GlobBuilder::new(&p)
            .literal_separator(true)
            .case_insensitive(cfg!(windows))
            .build()
            .map_err(|e| invalid("pattern", "glob", format!("Error: invalid glob {raw:?}: {e}")))?;
        if !neg {
            any_include = true;
            max_depth = match (max_depth, (!p.contains("**")).then(|| p.split('/').filter(|s| !s.is_empty()).count())) {
                (Some(cur), Some(depth)) => Some(cur.max(depth)),
                _ => None,
            };
        }
        rules.push((glob.compile_matcher(), neg));
    }
    Ok(OrderedGlobs { rules, any_include, max_depth: if any_include { max_depth } else { None } })
}

/// On POSIX a leading `/` is absolute; on Windows only drive-rooted or UNC/device paths are absolute,
/// leaving a single leading `/` to anchor at `path`.
fn is_absolute_pattern(pattern: &str) -> bool {
    if cfg!(windows) { is_unc_or_smb(pattern) || Path::new(pattern).is_absolute() } else { pattern.starts_with('/') || Path::new(pattern).is_absolute() }
}

/// `requestedGlobPatterns`: each pattern as `normalizeInputPath` (`~` expanded) and `canonicalizeGlobSlashes` leave it,
/// without repeats.
pub(in crate::fs) fn glob_patterns(args: &JsonValue) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for pattern in arg_strings(args, "pattern").iter().filter(|p| !p.is_empty()) {
        let pattern = canonical_glob_slashes(&super::super::read::normalize_input_path(pattern));
        if !out.contains(&pattern) {
            out.push(pattern);
        }
    }
    out
}

/// The `path` and patterns as the glob reads them, shared by the call and its cache roots: `path` as `normalizeInputPath`
/// leaves it (`~` expanded; search-glob-tool.mjs:553), and a glob written as the path (with no pattern) is the pattern,
/// searched from the cwd (`requestedGlobPatterns`), unless the path is a UNC or device spelling, which stays a path to be refused.
pub(in crate::fs) fn glob_scope(path: Option<&str>, mut patterns: Vec<String>) -> (String, Vec<String>) {
    let mut path = super::super::read::normalize_input_path(path.unwrap_or("."));
    if path.is_empty() {
        path = ".".to_owned();
    }
    let unc = is_unc_or_smb(&path) || win32_unc_resolution(&path).is_some();
    if !unc && patterns.is_empty() && has_glob_magic(&path) {
        patterns = vec![canonical_glob_slashes(&path)];
        path = ".".to_owned();
    }
    (path, patterns)
}

/// `globBaseEntry`: the walk root and pattern prefix of a `path` carrying glob magic, unless it literally names a directory.
async fn wildcard_scope(ctx: &ToolContext, raw: &str) -> (String, String) {
    let literal = async {
        let abs = super::super::read::guarded_target(ctx, raw).await.ok()?.ok()?;
        ctx.files.stat(ctx.io.interactive, abs).await.ok().filter(|stat| stat.kind == EntryKind::Dir)
    };
    if !has_glob_magic(raw) || literal.await.is_some() {
        return (raw.to_owned(), String::new());
    }
    let (base, rest) = extract_glob_base_directory(&canonical_glob_slashes(raw));
    let mut segments: Vec<&str> = rest.split('/').filter(|s| !s.is_empty()).collect();
    // A trailing `*` ("cache/*") is the children themselves: the pattern supplies the leaf match.
    if segments.last() == Some(&"*") {
        segments.pop();
    }
    (base.unwrap_or_else(|| ".".to_owned()), segments.join("/"))
}

/// The base used by each glob group, including groups outside the caller's project.
pub fn glob_result_roots(args: &JsonValue) -> Option<Vec<String>> {
    let args = promote_legacy_args(args.clone(), true);
    let given = super::super::common::optional_path_arg(&args, "path", |_| String::new()).ok()?;
    let (mut path, patterns) = glob_scope(given, glob_patterns(&args));
    // A `path` naming a set of directories is walked from its static base, as the call does; a directory literally so
    // named lies below that base, so the base covers it.
    if has_glob_magic(&path) && !is_unc_or_smb(&path) && win32_unc_resolution(&path).is_none() {
        path = extract_glob_base_directory(&canonical_glob_slashes(&path)).0.unwrap_or_else(|| ".".to_owned());
    }
    let mut roots = Vec::new();
    if patterns.is_empty() || patterns.iter().any(|p| !is_absolute_pattern(p.trim_start_matches('!'))) {
        roots.push(path.clone());
    }
    roots.extend(patterns.iter().filter(|p| is_absolute_pattern(p)).map(|p| extract_glob_base_directory(p).0.unwrap_or_else(|| path.clone())));
    Some(roots)
}

/// Node's win32 `path.resolve` of a path it reads as a UNC or device root whatever its separators (`/\server/share`,
/// `\/./C:/x`): the `\\server\share\…` it resolves to; `None` for any other path.
fn win32_unc_resolution(raw: &str) -> Option<String> {
    if !cfg!(windows) {
        return None;
    }
    let fwd = raw.replace('\\', "/");
    let root_len = parse_root_len(&fwd);
    if !fwd.starts_with("//") || root_len <= 1 {
        return None;
    }
    let mut rest: Vec<&str> = Vec::new();
    for segment in fwd[root_len..].split('/') {
        match segment {
            "" | "." => {}
            ".." => {
                rest.pop();
            }
            s => rest.push(s),
        }
    }
    let root = format!("{}/", fwd[..root_len].trim_end_matches('/'));
    Some(format!("{root}{}", rest.join("/")).replace('/', "\\"))
}

/// Node `globUncRefusal`: the base path (as given, then resolved) and every absolute pattern, before any walk.
fn glob_unc_refusal(ctx: &ToolContext, raw: &str, patterns: &[String]) -> Option<String> {
    let refuse = |shown: &str| {
        format!(
            "Error: glob refuses UNC/SMB path {}; remote share access is blocked to prevent NTLM credential leaks",
            serde_json::to_string(&super::super::patch_guard::normalize_output_path(shown)).unwrap_or_default()
        )
    };
    // A project root may itself be a share or an extended-length path: what lies inside it is not a share.
    let roots = super::super::path_admit::roots_of(ctx.cwd.as_path());
    let leaves = |p: &str| !super::super::path_admit::inside(&roots, p);
    if leaves(raw) && is_unc_or_smb(raw) {
        return Some(refuse(raw));
    }
    if leaves(raw)
        && let Some(resolved) = win32_unc_resolution(raw)
    {
        return Some(refuse(&resolved));
    }
    if let Ok(resolved) = super::super::common::lexical_path(&ctx.cwd, raw)
        && leaves(&resolved.as_path().to_string_lossy())
        && is_unc_or_smb(&resolved.as_path().to_string_lossy())
    {
        return Some(refuse(&resolved.as_path().to_string_lossy()));
    }
    patterns.iter().find(|p| is_absolute_pattern(p) && leaves(p) && is_unc_or_smb(p)).map(|p| refuse(p))
}

/// The byte length of Node's `path.parse(raw).root` (win32 on Windows, posix elsewhere) of a `/`-spelled path:
/// a UNC share keeps its server and share, a device path its namespace, a drive its letter in either case.
pub(in crate::fs) fn parse_root_len(raw: &str) -> usize {
    let b = raw.as_bytes();
    if !cfg!(windows) {
        return usize::from(b.first() == Some(&b'/'));
    }
    let sep = |i: usize| b.get(i) == Some(&b'/');
    if sep(0) {
        if b.len() == 1 || !sep(1) {
            return 1;
        }
        let mut j = 2;
        let mut last = j;
        while j < b.len() && !sep(j) {
            j += 1;
        }
        if j < b.len() && j != last {
            last = j;
            while j < b.len() && sep(j) {
                j += 1;
            }
            if j < b.len() && j != last {
                last = j;
                while j < b.len() && !sep(j) {
                    j += 1;
                }
                if j == b.len() {
                    return j;
                }
                if j != last {
                    return j + 1;
                }
            }
        }
        return 1;
    }
    if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        return if sep(2) { 3 } else { 2 };
    }
    0
}

const EXPAND_DEADLINE: Duration = Duration::from_millis(1_500);
const EXPAND_CANDIDATE_CAP: usize = 200;

/// Node `segmentMatcher`: one path segment's matcher; `None` for `**` or an unclosed class or brace.
fn segment_matcher(segment: &str) -> Option<regex::Regex> {
    if segment.contains("**") {
        return None;
    }
    let mut source = String::new();
    let mut rest = segment;
    while let Some(ch) = rest.chars().next() {
        rest = &rest[ch.len_utf8()..];
        match ch {
            '*' => source.push_str("[^/]*"),
            '?' => source.push_str("[^/]"),
            '[' => {
                let end = rest.find(']')?;
                let inner: String = rest[..end].chars().map(|c| if matches!(c, '\\' | '[' | '&' | '~') { format!("\\{c}") } else { c.to_string() }).collect();
                source.push_str(&format!("[{inner}]"));
                rest = &rest[end + 1..];
            }
            '{' => {
                let end = rest.find('}')?;
                let alternatives: Vec<String> = rest[..end].split(',').map(regex::escape).collect();
                source.push_str(&format!("(?:{})", alternatives.join("|")));
                rest = &rest[end + 1..];
            }
            other => source.push_str(&regex::escape(&other.to_string())),
        }
    }
    let flags = if cfg!(windows) { "(?i)" } else { "" };
    regex::Regex::new(&format!("{flags}^{source}$")).ok()
}

/// Node `expandAbsoluteGlob`: the pattern descended segment by segment (one listing per surviving
/// directory, at most 200 candidates, 1.5 s), its matches that are files or directories; `None`
/// when the pattern is not absolute, has no magic, or uses a construct this does not expand.
async fn expand_absolute_glob(ctx: &ToolContext, pattern: &str, limit: usize) -> Option<Vec<String>> {
    let raw = pattern.replace('\\', "/");
    if !is_absolute_pattern(&raw) || !has_glob_magic(&raw) {
        return None;
    }
    let stop = Instant::now() + EXPAND_DEADLINE;
    let root_len = parse_root_len(&raw);
    if root_len == 0 {
        return None;
    }
    let segments: Vec<&str> = raw[root_len..].split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return None;
    }
    let root = if cfg!(windows) { raw[..root_len].replace('/', "\\") } else { raw[..root_len].to_owned() };
    let mut current = vec![super::super::read::guarded_target(ctx, &root).await.ok()?.ok()?];
    for segment in segments {
        if Instant::now() >= stop {
            return None;
        }
        if !has_glob_magic(segment) {
            current = current.iter().filter_map(|dir| AbsPath::new(dir.as_path().join(segment))).collect();
            continue;
        }
        let matcher = segment_matcher(segment)?;
        let mut next = Vec::new();
        for dir in &current {
            if next.len() >= EXPAND_CANDIDATE_CAP || Instant::now() >= stop {
                break;
            }
            if !super::super::common::followable(ctx, dir).await {
                continue;
            }
            let Ok(entries) = ctx.files.list_dir(ctx.io.interactive, dir.clone()).await else { continue };
            for entry in entries {
                let Some(name) = entry.path.as_path().file_name() else { continue };
                if !matcher.is_match(&name.to_string_lossy()) {
                    continue;
                }
                next.push(entry.path);
                if next.len() >= EXPAND_CANDIDATE_CAP {
                    break;
                }
            }
        }
        current = next;
        if current.is_empty() {
            return Some(Vec::new());
        }
    }
    let mut found = Vec::new();
    for candidate in current {
        if found.len() >= limit || Instant::now() >= stop {
            break;
        }
        if super::super::common::followable(ctx, &candidate).await
            && let Ok(stat) = ctx.files.stat(ctx.io.interactive, candidate.clone()).await
            && matches!(stat.kind, EntryKind::File | EntryKind::Dir)
        {
            found.push(fwd(candidate.as_path()));
        }
    }
    Some(found)
}

/// Node `expandAbsoluteGlobs`: every absolute pattern expanded, deduplicated, in order.
async fn expand_absolute_globs(ctx: &ToolContext, patterns: &[String], limit: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for pattern in patterns {
        if out.len() >= limit {
            break;
        }
        for found in expand_absolute_glob(ctx, pattern, limit).await.unwrap_or_default() {
            if !out.contains(&found) {
                out.push(found);
            }
        }
    }
    out
}

pub struct GlobTool {
    spec: ToolSpec,
}

impl GlobTool {
    pub fn new() -> Self {
        Self { spec: spec_from_def(GLOB_SPEC, true, &[]) }
    }
}

impl Default for GlobTool {
    fn default() -> Self {
        Self::new()
    }
}

/// The footer for the `kept` leading lines: how many complete rows they hold and the offset after them.
fn locator_footer(kept: &[&str], target: &str, offset: usize) -> String {
    let visible = kept.iter().filter(|line| !line.is_empty() && !["#", "...", "[", "("].iter().any(|p| line.starts_with(p))).count();
    cap_marker(
        &format_cap_size(locator_max_bytes()),
        &format!("{visible} complete row(s) shown for path={}", serde_json::to_string(target).unwrap_or_default()),
        Some((offset + visible) as u64),
        "",
    )
}

/// Node's locator byte budget (`capLineOrientedToolOutput` with `_locatorBudgetFooter`): the most leading lines that
/// fit in 20 KB together with a footer naming the complete rows they hold and the offset after them.
fn locator_budget(text: String, target: &str, offset: usize) -> String {
    if text.len() <= locator_max_bytes() {
        return text;
    }
    let lines: Vec<&str> = text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l)).collect();
    let footer = |kept: &[&str]| locator_footer(kept, target, offset);
    let (mut lo, mut hi, mut best) = (0usize, lines.len(), String::new());
    while lo <= hi {
        let mid = (lo + hi) / 2;
        let kept = &lines[..mid];
        let candidate = format!("{}{}{}", kept.join("\n"), if kept.is_empty() { "" } else { "\n" }, footer(kept));
        if candidate.len() <= locator_max_bytes() {
            best = candidate;
            lo = mid + 1;
        } else if mid == 0 {
            break;
        } else {
            hi = mid - 1;
        }
    }
    if best.is_empty() { byte_prefix(&footer(&[]), locator_max_bytes()).to_owned() } else { best }
}

/// Visit files under `root` matching any pattern, in walk order.
#[allow(clippy::too_many_arguments, reason = "the walk scope, budget and visitor are independent inputs")]
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn visit_glob(
    ctx: &ToolContext,
    root: &AbsPath,
    globs: OrderedGlobs,
    include_noise: bool,
    cap: Option<usize>,
    budget: u64,
    unique: bool,
    visit: impl FnMut(WalkEntry) -> bool,
) -> Result<(bool, bool), ToolError> {
    let root_path = root.as_path();
    let descent = Descent { max_depth: globs.max_depth, bare: if include_noise { Vec::new() } else { noise_bare() }, ..Descent::default() };
    let request = WalkRequest {
        root: root.clone(),
        recursive: true,
        include_hidden: true,
        respect_ignore: !include_noise,
        require_git: true,
        include_dirs: false,
        prune: root_scan_prunes(root, cfg!(not(windows))),
        descent,
        server: Some(SearchClass::Bulk),
    };
    let mut seen = HashSet::new();
    let mut rel_buf = String::new();
    visit_walk_stamped(
        ctx,
        request,
        |entry| {
            let path = entry.path.as_path();
            let rel_path = path.strip_prefix(root_path).unwrap_or(path);
            if !include_noise && rel_path.file_name().is_some_and(|name| super::super::list::is_noise(&name.to_string_lossy())) {
                return false;
            }
            write_fwd(rel_path, &mut rel_buf);
            globs.keeps(&rel_buf) && (!unique || seen.insert(entry.path.clone()))
        },
        cap,
        budget,
        visit,
    )
    .await
}

/// The read tool's inventory, ranked newest-first up to `keep` entries using per-parent [`super::super::common::admit_dirs`]
/// and [`locator_mtime`] (using walker-carried find-data mtime on Windows when available, else non-following lstat).
/// Entries refused by the read guard stay in the inventory at mtime 0 without paying a following stat so the survey
/// still reports their refusals and counts them toward `total`.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(crate) async fn glob_files(
    ctx: &ToolContext,
    root: &AbsPath,
    patterns: &[String],
    include_noise: bool,
    cap: Option<usize>,
    keep: usize,
) -> Result<(Vec<AbsPath>, usize, bool, bool, bool, Turn), ToolError> {
    let globs = compile_globs(patterns)?;
    let work = |budget: u64| async move {
        let mut entries = Vec::new();
        let (complete, capped) = visit_glob(ctx, root, globs, include_noise, cap, budget, false, |entry| {
            entries.push(entry);
            true
        })
        .await?;
        let total = entries.len();
        if total == 0 || keep == 0 {
            return Ok::<_, ToolError>((Vec::new(), total, complete, capped, false));
        }
        use futures::StreamExt as _;
        let mut followed_link = entries.iter().any(|e| e.kind == EntryKind::Symlink);
        let mut top = Top::new(keep);
        let files = entries.iter().filter(|entry| entry.kind == EntryKind::File).map(|entry| &entry.path);
        let allowed_parents = super::super::common::admit_dirs(ctx, parent_dirs(files)).await?;
        let roots = super::super::path_admit::roots_of(ctx.cwd.as_path());
        {
            let stamps: Vec<_> = entries
                .into_iter()
                .map(|entry| {
                    let roots = &roots;
                    let allowed_parents = &allowed_parents;
                    async move {
                        let res = locator_mtime(ctx, roots, allowed_parents, &entry.path, entry.kind, entry.modified).await;
                        (entry.path, res)
                    }
                })
                .collect();
            let mut stamped = futures::stream::iter(stamps).buffer_unordered(STATS_AHEAD);
            while let Some((path, res)) = stamped.next().await {
                if ctx.cancel.is_cancelled() {
                    return Err(cancelled());
                }
                let (mtime, linked) = res.unwrap_or((None, false));
                followed_link |= linked;
                top.push((Reverse(mtime.unwrap_or(0)), path));
            }
        }
        let out = top.sorted().into_iter().map(|(_, p)| p).collect();
        Ok::<_, ToolError>((out, total, complete, capped, followed_link))
    };
    let ((found, total, complete, capped, followed_link), turn) = broad_search_turn(ctx, BROAD_REFUSALS[1], work).await?;
    Ok((found, total, complete, capped, followed_link, turn))
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
enum GlobOrder {
    Natural,
    Stamped(Reverse<u128>, String),
    Unstamped,
}

#[derive(Eq, PartialEq)]
struct GlobRank {
    path: AbsPath,
    order: GlobOrder,
    ordinal: usize,
}

impl Ord for GlobRank {
    fn cmp(&self, other: &Self) -> Ordering {
        self.order
            .cmp(&other.order)
            .then_with(|| {
                if matches!(&self.order, GlobOrder::Natural) { self.path.cmp(&other.path) } else { Ordering::Equal }
                // Keep failed stats in walk order, and retain the order of case-folded ties on Windows.
            })
            .then_with(|| self.ordinal.cmp(&other.ordinal))
            .then_with(|| self.path.cmp(&other.path))
    }
}

impl PartialOrd for GlobRank {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

struct GlobRanking {
    top: Top<GlobRank>,
    natural: bool,
    cap: Option<usize>,
    total: usize,
    missing_stat: bool,
}

impl GlobRanking {
    fn rank(&self, number: usize, path: AbsPath, mtime: Option<u128>) -> GlobRank {
        let order = if self.natural {
            GlobOrder::Natural
        } else if let Some(mtime) = mtime {
            let key = fwd(path.as_path());
            GlobOrder::Stamped(Reverse(mtime), if cfg!(windows) { key.to_lowercase() } else { key })
        } else {
            GlobOrder::Unstamped
        };
        GlobRank { path, order, ordinal: self.total + number }
    }
}

struct GlobBatch {
    top: Top<GlobRank>,
    added: Option<HashSet<AbsPath>>,
    total: usize,
    missing_stat: bool,
    followed_link: bool,
    complete: bool,
    capped: bool,
}

fn new_glob_path(path: &AbsPath, seen: Option<&HashSet<AbsPath>>, added: Option<&mut HashSet<AbsPath>>) -> bool {
    match (seen, added) {
        (Some(seen), Some(added)) => !seen.contains(path) && added.insert(path.clone()),
        _ => true,
    }
}

/// Rank a group transactionally: a refusal must not leak its paths or affect a later group's deduplication.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn rank_glob_group(
    ctx: &ToolContext,
    root: &AbsPath,
    patterns: &[String],
    include_noise: bool,
    ranking: &GlobRanking,
    seen: Option<&HashSet<AbsPath>>,
) -> Result<(GlobBatch, Turn), ToolError> {
    let globs = compile_globs(patterns)?;
    broad_search_turn(ctx, BROAD_REFUSALS[1], |budget| async move {
        use futures::StreamExt as _;
        let mut added = seen.map(|_| HashSet::new());
        let mut top = Top::new(ranking.top.bound);
        let mut total = 0;
        // The unbounded variant caps the combined inventory in walk order, before ranking.
        let remaining = ranking.cap.map_or(usize::MAX, |cap| cap.saturating_sub(ranking.total));
        if ranking.natural {
            let mut merged_cap = false;
            let (complete, walk_cap) = visit_glob(ctx, root, globs, include_noise, ranking.cap, budget, true, |entry| {
                if !new_glob_path(&entry.path, seen, added.as_mut()) {
                    return true;
                }
                if total == remaining {
                    merged_cap = true;
                    return false;
                }
                top.push(ranking.rank(total, entry.path, None));
                total += 1;
                true
            })
            .await?;
            return Ok(GlobBatch { top, added, total, missing_stat: false, followed_link: false, complete, capped: walk_cap || merged_cap });
        }

        // Keep the enumeration's soft deadline separate from the metadata budget.
        let mut entries = Vec::new();
        let mut followed_link = false;
        let mut merged_cap = false;
        let (complete, walk_cap) = visit_glob(ctx, root, globs, include_noise, ranking.cap, budget, true, |entry| {
            followed_link |= entry.kind == EntryKind::Symlink;
            if !new_glob_path(&entry.path, seen, added.as_mut()) {
                return true;
            }
            if entries.len() >= remaining {
                merged_cap = true;
                return false;
            }
            entries.push(entry);
            true
        })
        .await?;
        let capped = walk_cap || merged_cap;
        let mut missing_stat = false;
        let files = entries.iter().filter(|entry| entry.kind == EntryKind::File).map(|entry| &entry.path);
        let allowed_parents = super::super::common::admit_dirs(ctx, parent_dirs(files)).await?;
        let roots = super::super::path_admit::roots_of(ctx.cwd.as_path());
        {
            let mut stamped = futures::stream::iter(entries.into_iter().enumerate().map(|(number, entry)| {
                let roots = &roots;
                let allowed_parents = &allowed_parents;
                async move {
                    let mtime = locator_mtime(ctx, roots, allowed_parents, &entry.path, entry.kind, entry.modified).await;
                    (number, entry.path, mtime)
                }
            }))
            .buffer_unordered(STATS_AHEAD);
            while let Some((number, path, mtime)) = stamped.next().await {
                if ctx.cancel.is_cancelled() {
                    return Err(cancelled());
                }
                let Some((mtime, linked)) = mtime else { continue };
                followed_link |= linked;
                total += 1;
                missing_stat |= mtime.is_none();
                top.push(ranking.rank(number, path, mtime));
            }
        }
        Ok(GlobBatch { top, added, total, missing_stat, followed_link, complete, capped })
    })
    .await
}
#[async_trait]
impl Tool for GlobTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        with_broad_times(self.respond(ctx, args)).await
    }
}
/// arg-guard.mjs (glob): `sort` is natural or mtime (after a trim) and nothing else.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn glob_sort_is_natural(args: &JsonValue) -> Result<bool, ToolError> {
    match args.get("sort") {
        None => Ok(false),
        Some(JsonValue::String(sort)) => match mixdog_js::js_trim(sort) {
            "natural" => Ok(true),
            "mtime" => Ok(false),
            _ => {
                let got = JsonValue::String(mixdog_js::js_trim(sort).to_owned());
                Err(invalid("sort", "type", format!("Error: glob arg \"sort\" must be one of natural|mtime (got {got})")))
            }
        },
        Some(other) => Err(invalid(
            "sort",
            "type",
            format!("Error: glob arg \"sort\" must be one of natural|mtime (got {})", super::super::read_legacy::describe_type(other)),
        )),
    }
}

fn strip_dot_slash(mut s: &str) -> &str {
    while let Some(rest) = s.strip_prefix("./") {
        s = rest;
    }
    s
}

fn anchor_glob_rest(rest: &str) -> String {
    if rest.is_empty() { "/**".to_owned() } else { format!("/{rest}") }
}

fn fixed_relative_prefix(pattern: &str) -> Option<(Vec<String>, String)> {
    let trimmed = strip_dot_slash(pattern.trim());
    let (base, rest) = extract_glob_base_directory(trimmed);
    let base = base?;
    if !cfg!(windows) && base.contains('\\') {
        return None;
    }
    let parts: Vec<String> = base.split('/').filter(|s| !s.is_empty() && *s != ".").map(str::to_owned).collect();
    if parts.is_empty() || parts.iter().any(|s| s == "..") {
        return None;
    }
    Some((parts, rest))
}

enum SubdirProbe {
    Dir(AbsPath),
    Missing,
    Fallback,
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn probe_relative_subdir(ctx: &ToolContext, root: &AbsPath, parts: &[String], include_noise: bool) -> Result<SubdirProbe, ToolError> {
    if !include_noise && parts.iter().any(|part| super::super::list::is_noise(part.as_str())) {
        return Ok(SubdirProbe::Missing);
    }
    let prunes = root_scan_prunes(root, cfg!(not(windows)));
    let mut cur = root.clone();
    for (idx, part) in parts.iter().enumerate() {
        let Some(mut target) = AbsPath::new(cur.as_path().join(part)) else { return Ok(SubdirProbe::Fallback) };
        if idx == 0 && prunes.contains(&target) {
            return Ok(SubdirProbe::Missing);
        }
        match ctx.files.lstat_for_locator(ctx.io.interactive, target.clone()).await {
            Ok(stat) if stat.kind == EntryKind::Dir => {}
            Ok(stat) if stat.kind == EntryKind::Symlink => {
                // A walk from `root` never enters a symlink directory; only a leaf symlink could itself match.
                return Ok(if idx + 1 < parts.len() { SubdirProbe::Missing } else { SubdirProbe::Fallback });
            }
            Ok(_) => return Ok(SubdirProbe::Missing),
            Err(e) if matches!(e.kind, FsErrorKind::NotFound | FsErrorKind::NotADirectory) => return Ok(SubdirProbe::Missing),
            Err(_) => return Ok(SubdirProbe::Fallback),
        }
        if !super::super::common::followable(ctx, &target).await {
            return Ok(SubdirProbe::Fallback);
        }
        if !include_noise {
            // Verify the root walk's ignore rules (.gitignore, .ignore, excludes) admit this directory before entering it.
            let probe_req = WalkRequest {
                root: cur.clone(),
                recursive: false,
                include_hidden: true,
                respect_ignore: true,
                require_git: true,
                include_dirs: true,
                prune: if idx == 0 { prunes.clone() } else { Vec::new() },
                descent: Descent { max_depth: Some(1), bare: noise_bare(), ..Descent::default() },
                server: None,
            };
            let mut walk = ctx.files.walk(ctx.io.maintenance, probe_req);
            let mut admitted = false;
            loop {
                match guarded(ctx, "glob", walk.next()).await {
                    Ok(Some(Ok(entry)))
                        if if cfg!(windows) {
                            entry.path.as_path().to_string_lossy().eq_ignore_ascii_case(&target.as_path().to_string_lossy())
                        } else {
                            entry.path == target
                        } =>
                    {
                        admitted = entry.kind == EntryKind::Dir;
                        if admitted {
                            target = entry.path;
                        }
                        break;
                    }
                    Ok(Some(Ok(_))) => {}
                    Ok(Some(Err(_))) => {
                        let _ = guarded(ctx, "close", walk.close()).await;
                        return Ok(SubdirProbe::Fallback);
                    }
                    Ok(None) => break,
                    Err(e) => {
                        let _ = guarded(ctx, "close", walk.close()).await;
                        return Err(e);
                    }
                }
            }
            let _ = guarded(ctx, "close", walk.close()).await;
            if !admitted {
                return Ok(SubdirProbe::Missing);
            }
            // A nested `.git` stops a walk rooted at `target` from loading parent `.gitignore` files from `root`.
            if ctx.files.lstat_for_locator(ctx.io.interactive, target.join(".git")).await.is_ok() {
                return Ok(SubdirProbe::Fallback);
            }
        }
        cur = target;
    }
    Ok(SubdirProbe::Dir(cur))
}

fn relative_group_label(raw: &str, prefix: &str) -> String {
    let raw = raw.replace('\\', "/");
    let raw = raw.trim_end_matches('/');
    if raw.is_empty() || raw == "." { prefix.to_owned() } else { format!("{raw}/{prefix}") }
}

fn push_positive_group(groups: &mut Vec<(AbsPath, Vec<String>, String)>, group_root: AbsPath, rest: String, label: String) {
    match groups.iter_mut().find(|(r, rels, _)| *r == group_root && !rels.is_empty() && !rels.iter().any(|p| p.starts_with('!'))) {
        Some((_, rels, _)) if rels.contains(&rest) => {}
        Some((_, rels, _)) => rels.push(rest),
        None => groups.push((group_root, vec![rest], label)),
    }
}

/// Common fixed directory prefix of relative patterns when negated patterns are present, with rewritten patterns.
fn narrowed_negated_relative(relative: &[&String]) -> Option<(Vec<String>, Vec<String>)> {
    let mut common: Option<Vec<String>> = None;
    for p in relative.iter().filter(|p| !p.starts_with('!')) {
        let (parts, _) = fixed_relative_prefix(p)?;
        common = Some(match common {
            None => parts,
            Some(prev) => prev.into_iter().zip(parts).take_while(|(a, b)| a == b).map(|(a, _)| a).collect(),
        });
    }
    let common = common.filter(|c| !c.is_empty())?;
    let prefix_slash = format!("{}/", common.join("/"));
    let mut rewritten = Vec::with_capacity(relative.len());
    for p in relative {
        if let Some(neg_body) = p.strip_prefix('!') {
            let neg_trimmed = neg_body.trim();
            let anchored = neg_trimmed.starts_with('/') || neg_trimmed.starts_with("./");
            let stripped = strip_dot_slash(neg_trimmed).trim_start_matches('/');
            if let Some(rest) = stripped.strip_prefix(&prefix_slash) {
                rewritten.push(format!("!{}", anchor_glob_rest(rest.trim_start_matches('/'))));
            } else if !anchored && (!stripped.contains('/') || stripped.strip_prefix("**/").is_some_and(|rest| !rest.contains('/'))) {
                rewritten.push((*p).clone());
            } else {
                return None;
            }
        } else {
            let stripped = strip_dot_slash(p.trim()).trim_start_matches('/');
            let rest = stripped.strip_prefix(&prefix_slash)?;
            rewritten.push(anchor_glob_rest(rest.trim_start_matches('/')));
        }
    }
    Some((common, rewritten))
}

/// Node `buildGlobPatternGroups`: each pattern with a fixed directory prefix is walked from that prefix, anchored there;
/// the others from `root`. Each group carries the root Node names it by (`normalizeOutputPath(root)`). The inner `Err` is
/// the answer for a `root` that is not a directory.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn glob_groups(
    ctx: &ToolContext,
    raw: &str,
    root: &AbsPath,
    patterns: &[String],
    include_noise: bool,
) -> Result<Result<Vec<(AbsPath, Vec<String>, String)>, String>, ToolError> {
    let (absolute, relative): (Vec<&String>, Vec<&String>) = patterns.iter().partition(|p| is_absolute_pattern(p));
    let mut groups: Vec<(AbsPath, Vec<String>, String)> = Vec::new();
    let root_label = raw.replace('\\', "/");
    if !relative.is_empty() || absolute.is_empty() {
        if let Some(missing) = require_dir(ctx, raw, root).await? {
            return Ok(Err(missing));
        }
        if relative.is_empty() {
            groups.push((root.clone(), Vec::new(), root_label.clone()));
        } else if relative.iter().any(|p| p.starts_with('!')) {
            if let Some((parts, rewritten)) = narrowed_negated_relative(&relative) {
                match probe_relative_subdir(ctx, root, &parts, include_noise).await? {
                    SubdirProbe::Dir(sub_root) => {
                        groups.push((sub_root, rewritten, relative_group_label(raw, &parts.join("/"))));
                    }
                    SubdirProbe::Missing => {}
                    SubdirProbe::Fallback => {
                        groups.push((root.clone(), relative.into_iter().cloned().collect(), root_label.clone()));
                    }
                }
            } else {
                groups.push((root.clone(), relative.into_iter().cloned().collect(), root_label.clone()));
            }
        } else {
            for pattern in relative {
                if let Some((parts, rest)) = fixed_relative_prefix(pattern) {
                    match probe_relative_subdir(ctx, root, &parts, include_noise).await? {
                        SubdirProbe::Dir(sub_root) => {
                            push_positive_group(&mut groups, sub_root, anchor_glob_rest(&rest), relative_group_label(raw, &parts.join("/")));
                        }
                        SubdirProbe::Missing => {}
                        SubdirProbe::Fallback => {
                            push_positive_group(&mut groups, root.clone(), pattern.clone(), root_label.clone());
                        }
                    }
                } else {
                    push_positive_group(&mut groups, root.clone(), pattern.clone(), root_label.clone());
                }
            }
        }
    }
    for pattern in absolute {
        let (base, rest) = extract_glob_base_directory(pattern);
        let (group_root, label) = match base {
            Some(base) => match super::super::read::guarded_target(ctx, &base).await? {
                Ok(abs) => (abs, base.replace('\\', "/")),
                Err(refusal) => return Ok(Err(refusal)),
            },
            None => (root.clone(), root_label.clone()),
        };
        let rest = anchor_glob_rest(&rest);
        push_positive_group(&mut groups, group_root, rest, label);
    }
    Ok(Ok(groups))
}

/// The answer's `local_search` telemetry: the walk is one bulk request of `walk_ms`; `admitted` reports the broad admission.
fn glob_local_search(walk_ms: u64, admitted: bool) -> JsonValue {
    let mut local_search = serde_json::Map::new();
    if admitted {
        local_search.insert("broad_admissions".to_owned(), 1.into());
        local_search.insert("broad_admission_wait_ms".to_owned(), 0.into());
    }
    for (key, value) in
        [("native_bulk_requests", 1), ("native_bulk_queue_ms", 0), ("native_bulk_handler_ms", walk_ms), ("native_hits", 1), ("native_ms", walk_ms)]
    {
        local_search.insert(key.to_owned(), value.into());
    }
    JsonValue::Object(local_search)
}
impl GlobTool {
    async fn respond(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let args = promote_legacy_args(args, true);
        // arg-guard.mjs (glob): a `path` or `root` that is not a string, an array included, is refused; a null or
        // blank one is absent and the search runs from the cwd.
        let path = super::super::common::optional_path_arg(&args, "path", |got| format!("Error: glob arg \"path\" must be string (got {got})"))?;
        super::super::common::optional_path_arg(&args, "root", |got| format!("Error: glob arg \"root\" must be string (got {got})"))?;
        if let Some(items) = args.get("pattern").and_then(JsonValue::as_array)
            && items.len() > GLOB_MAX_PATTERNS
        {
            return Err(invalid(
                "pattern",
                "maxItems",
                format!("Error: glob arg \"pattern\" must have at most {GLOB_MAX_PATTERNS} items (got {})", items.len()),
            ));
        }
        let budget_target = path.map(str::trim).filter(|s| !s.is_empty()).unwrap_or(".");
        let (mut raw, mut patterns) = glob_scope(path, glob_patterns(&args));
        // `globBaseEntry`: a `path` that names a set of directories walks from its static base, its wildcard part
        // folded into each relative pattern.
        // A UNC or device spelling (`\\?\…`) is refused whole below, never read as a glob.
        let refuse = |text: String| fail(ToolErrorCode::Failed { reason: text.clone() }, text);
        if let Some(text) = glob_unc_refusal(ctx, &raw, &patterns) {
            return Err(refuse(text));
        }
        if let Err(text) = super::super::read::guarded_target(ctx, &raw).await? {
            return Err(refuse(text));
        }
        let (scoped, prefix) = wildcard_scope(ctx, &raw).await;
        raw = scoped;
        if !prefix.is_empty() {
            for pattern in patterns.iter_mut().filter(|p| !is_absolute_pattern(p.trim_start_matches('!'))) {
                *pattern = match pattern.strip_prefix('!') {
                    Some(rest) => format!("!{prefix}/{}", strip_dot_slash(rest.trim()).trim_start_matches('/')),
                    None => format!("{prefix}/{}", strip_dot_slash(pattern.trim()).trim_start_matches('/')),
                };
            }
        }
        let raw = raw.as_str();
        let natural = glob_sort_is_natural(&args)?;
        let limit = match arg_u64(&args, "limit") {
            Some(0) => usize::MAX,
            Some(n) => n as usize,
            None => env_default_limit("MIXDOG_GLOB_DEFAULT_HEAD_LIMIT", GLOB_DEFAULT_LIMIT),
        };
        let offset = arg_u64(&args, "offset").unwrap_or(0) as usize;
        if let Some(text) = glob_unc_refusal(ctx, raw, &patterns) {
            return Err(refuse(text));
        }
        let root = match super::super::read::guarded_target(ctx, raw).await? {
            Ok(root) => root,
            Err(text) => return Err(refuse(text)),
        };
        let include_noise = arg_bool(&args, "include_noise");
        let groups = match glob_groups(ctx, raw, &root, &patterns, include_noise).await? {
            Ok(groups) => groups,
            Err(missing) => return Ok(text_output(missing)),
        };
        let direct_expansion = patterns.iter().any(|p| is_absolute_pattern(p));
        // A bounded page is ranked over every match, as Node's windowed top-K pass counts them all;
        // an unbounded listing keeps at most GLOB_ACCUM_CAP matches and says so (Node's full rg listing).
        let cap = (limit == usize::MAX).then_some(GLOB_ACCUM_CAP);
        let mut bound = offset.saturating_add(limit);
        if cap.is_some() || !natural {
            bound = bound.min(GLOB_ACCUM_CAP);
        }
        let mut ranking = GlobRanking { top: Top::new(bound), natural, cap, total: 0, missing_stat: false };
        let (mut complete, mut capped) = (true, false);
        let mut followed_link = false;
        let mut errors = Vec::new();
        // Each walk deduplicates its own paths. Only overlapping roots need cross-group deduplication.
        let mut seen = groups
            .iter()
            .enumerate()
            .any(|(index, (root, _, _))| {
                groups[..index].iter().any(|(other, _, _)| root.as_path().starts_with(other.as_path()) || other.as_path().starts_with(root.as_path()))
            })
            .then(HashSet::new);
        let (mut walk_ms, mut admitted_directly, mut queued_behind_others) = (0u64, 0usize, false);
        for (group_root, rels, label) in &groups {
            if capped {
                break;
            }
            if let Some(missing) = require_dir(ctx, &fwd(group_root.as_path()), group_root).await? {
                errors.push(missing.trim_start_matches("Error: ").to_owned());
                continue;
            }
            let (batch, turn) = match rank_glob_group(ctx, group_root, rels, include_noise, &ranking, seen.as_ref()).await {
                Err(e) if refused_with(&e).is_some() => {
                    errors.push(format!("rg failed for {label}: {}", refused_with(&e).unwrap_or_default()));
                    continue;
                }
                found => found?,
            };
            walk_ms += turn.ran_ms;
            admitted_directly += usize::from(!turn.queued);
            queued_behind_others |= turn.queued;
            complete &= batch.complete;
            capped |= batch.capped;
            followed_link |= batch.followed_link;
            ranking.missing_stat |= batch.missing_stat;
            ranking.total += batch.total;
            if let Some(added) = batch.added {
                seen.as_mut().expect("deduplicated walk").extend(added);
            }
            if ranking.top.ranks.is_empty() {
                ranking.top = batch.top;
            } else {
                for rank in batch.top.ranks {
                    ranking.top.push(rank);
                }
            }
        }
        // Node's glob is one `--files` request to the search server: admitted as a broad search, served as a bulk
        // one (`search-admission.mjs`, `native-search-runner.mjs`, `local-search-telemetry.mjs`). The walk here is
        // that request: its handler time the walk's, from its admission on. A search that waited for its turn
        // (`broad_search`) reports no admission of its own: Node's gate tells it to whichever call handed the turn over
        // (`onAdmit` runs where the dispatch was scheduled), so the waiter's telemetry has neither `broad_admissions` nor
        // `broad_admission_wait_ms` (recorded: search-admission-waiter-telemetry).
        let local_search = glob_local_search(walk_ms, admitted_directly > 0 || !queued_behind_others);
        let text_output = |text: String, complete: bool, cache_safe: bool| {
            let mut output = text_output(text);
            output.meta = Some(serde_json::json!({
                "complete": complete,
                "cacheSafe": cache_safe,
                LOCAL_SEARCH_META: local_search,
            }));
            output
        };
        // `scanGlobGroups`' `Error: …` answer, a failure as Node's result classifier reads that text.
        if ranking.total == 0 && !errors.is_empty() {
            let text = format!("Error: {}", errors.join(" | "));
            return Err(fail(ToolErrorCode::Failed { reason: text.clone() }, text));
        }
        let total = ranking.total;
        // Node's bounded newest-first page is a top-(offset+limit+1) window of the whole set, counted in full, that
        // then passes the same GLOB_ACCUM_CAP fold as every listing (`mergeGlobRuns`).
        if !natural && limit != usize::MAX && offset.saturating_add(limit).saturating_add(1).min(total) > GLOB_ACCUM_CAP {
            capped = true;
        }
        let missing_stat = ranking.missing_stat;
        let page = ranking.top.into_page(offset).take(limit);
        // Node's `relativeSearchResultPath` strips `<cwd>/`; a filesystem root as the cwd already ends in its separator, so
        // no path starts with `<cwd>//` and every one stays absolute.
        let root_cwd = ctx.cwd.as_path().parent().is_none();
        let lines: Vec<String> = page.map(|row| if root_cwd { fwd(row.path.as_path()) } else { display_path(row.path.as_path(), &ctx.cwd) }).collect();
        let remaining = total.saturating_sub(offset + lines.len());
        let mut direct_fallback = false;
        let mut text = lines.join("\n");
        if remaining > 0 {
            text.push_str(&format!(
                "\n{}",
                window_marker("entries", offset as u64 + 1, (offset + lines.len()) as u64, Some(total as u64), Some((offset + lines.len()) as u64), None)
            ));
        }
        if lines.is_empty() {
            let shown_patterns = if patterns.len() == 1 { serde_json::to_string(&patterns[0]) } else { serde_json::to_string(&patterns) }.unwrap_or_default();
            let base_label = fwd(Path::new(raw));
            if total > 0 && offset >= total {
                text = format!("(no entries after offset={offset}; total={total}) pattern={shown_patterns} path={base_label}");
            } else {
                // The walk never follows a directory link; an absolute pattern that found nothing is
                // expanded straight off the filesystem before the miss is declared (Node `directAbsoluteMatches`).
                if errors.is_empty() {
                    direct_fallback = direct_expansion;
                    let want = if limit == usize::MAX { 50 } else { offset.saturating_add(limit) };
                    let direct = expand_absolute_globs(ctx, &patterns, want).await;
                    let shown: Vec<String> = direct.into_iter().skip(offset).take(limit).collect();
                    if !shown.is_empty() {
                        // The direct fallback can cross links outside the scanned roots.
                        return Ok(text_output(shown.join("\n"), false, false));
                    }
                }
                let base = match ctx.files.stat(ctx.io.interactive, root.clone()).await {
                    Ok(s) if s.kind == EntryKind::Dir => "path exists (dir)",
                    Ok(_) => "path exists (file)",
                    Err(_) => "path does not exist (ENOENT)",
                };
                let empty = if complete { "(no files found)" } else { "(no files found yet)" };
                text = format!("{empty} pattern={shown_patterns} path={base_label}; {base_label}: {base}");
            }
        }
        if !errors.is_empty() {
            text.push_str(&format!("\n... [warning] {}", errors.join(" | ")));
        }
        if capped {
            text.push_str(&format!("\n{}", cap_marker(&format!("{GLOB_ACCUM_CAP} matches"), "results incomplete", None, "narrow the pattern or path")));
        }
        if !complete {
            text.push_str("\n[warning] search deadline reached; partial results shown.");
        }
        let whole = complete && !capped && errors.is_empty() && !direct_fallback && text.len() <= locator_max_bytes() && !missing_stat;
        Ok(text_output(locator_budget(text, budget_target, offset), whole, natural || !followed_link))
    }
}
