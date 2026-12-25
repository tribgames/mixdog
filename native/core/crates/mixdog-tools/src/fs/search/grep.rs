//! `grep`: content search over the file service's text-search stream, paged and budgeted.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};

use super::*;

use super::super::grep_context::{SourceCache, Span};

mod retain;
use retain::{BareFit, BareRetainer, Label, RetainedMeta, decimal_len, decimal_len_u64};

type GrepIo<'a> = (&'a ToolContext, &'a mut SourceCache);

const GREP_SPEC: &str = include_str!("../specs/grep.json");
const GREP_DEFAULT_LIMIT: usize = 250;
/// `GREP_CTX_HEAD_LIMIT_MAX`: the match blocks one content-mode page may hold.
const GREP_CONTEXT_LIMIT_MAX: usize = 40;
/// The content matches one path's scan keeps at most.
const CONTENT_MATCH_CAP: usize = 200_000;
/// `PUBLIC_PATH_BATCH_LIMIT`: the scopes one grep `path` array may name.
const GREP_PATH_BATCH_LIMIT: usize = 10;
const BARE: Option<Span> = Some(Span { before: 0, after: 0 });
/// What an answer past the inline limit is cut to, all its sections together. The answers measured held a median of 27
/// files; this names most of those the model went on to, and a larger page cost more than the follow-ups it saved.
const GROUPED_MAX_BYTES: usize = 3 * 1024;
/// The least one section of such an answer gets, and what the sections of a call of very many may take together.
const GROUPED_SECTION_MIN: usize = 600;
const GROUPED_SECTIONS_MAX: usize = 14_000;
/// A section's heading in a grouped page names at most this much of its pattern and path.
const GROUPED_HEADING_MAX: usize = 400;
/// What a failed section left out of a grouped page shows of its error.
const GROUPED_ERROR_MAX: usize = 120;
/// The sections without a match are named by number once their names pass this.
const GROUPED_MISSED_MAX: usize = 1_000;

/// grep-request.mjs `resolveGrepWindow`: an explicit `output_mode` is the grep's mode (`content` is the bare listing,
/// `content_with_context` and no mode the one with the automatic window, which is this surface's `content`).
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn promote_output_mode(mut args: JsonValue) -> Result<JsonValue, ToolError> {
    let Some(map) = args.as_object_mut() else { return Ok(args) };
    let Some(raw) = map.get("output_mode").and_then(JsonValue::as_str).map(|s| mixdog_js::js_trim(s).to_owned()).filter(|s| !s.is_empty()) else {
        return Ok(args);
    };
    let (mode, bare) = match raw.as_str() {
        "files_with_matches" => ("files", false),
        "count" => ("count", false),
        "content" => ("content", true),
        "content_with_context" => ("content", false),
        _ => {
            let shown = serde_json::to_string(&map["output_mode"]).unwrap_or_default();
            return Err(invalid(
                "output_mode",
                "enum",
                format!("Error: invalid output_mode {shown}; expected one of files_with_matches, content, content_with_context, count"),
            ));
        }
    };
    map.shift_remove("output_mode");
    map.insert("mode".to_owned(), mode.into());
    if bare && ["context", "-B", "-A"].iter().all(|key| map.get(*key).is_none_or(JsonValue::is_null)) {
        map.insert("context".to_owned(), 0.into());
    }
    Ok(args)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Content,
    Files,
    Count,
}

#[derive(Clone)]
struct Hit {
    path: Arc<AbsPath>,
    line: u64,
    text: String,
    /// What the line adds to its file's count ([`SearchMatch::count`]).
    count: u64,
}

/// grep-pattern-fanout.mjs `candidateMatchTexts`: the text after every `:<digits>:` of an output line, each a
/// possible split of `path:line:text`; the whole line when there is none.
fn candidate_match_texts(line: &str) -> Vec<&str> {
    static SPLIT: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r":([0-9]+):").expect("a fixed pattern"));
    let mut out = Vec::new();
    let mut at = 0;
    // `re.lastIndex = hit.index + 1`: overlapping splits are all tried.
    while let Some(hit) = SPLIT.find_at(line, at) {
        out.push(&line[hit.end()..]);
        at = hit.start() + 1;
    }
    if out.is_empty() {
        out.push(line);
    }
    out
}

fn write_platform_label(out: &mut String, label: &str) {
    if std::path::MAIN_SEPARATOR == '/' {
        out.push_str(label);
    } else {
        for (i, part) in label.split('/').enumerate() {
            if i > 0 {
                out.push(std::path::MAIN_SEPARATOR);
            }
            out.push_str(part);
        }
    }
}

/// grep-pattern-fanout.mjs `attributeCombinedLines`: each output line goes to every pattern whose JavaScript regex
/// matches its text; a line none matches (the regex dialects differ, or the 500-column clip cut the match off) is
/// residual (at most 40 kept). `None` when the line's possible splits disagree on a pattern (`ambiguous`).
fn attribute_combined(hits: &[(Label, Hit)], regexes: &[mixdog_js::JsRegex]) -> Option<(Vec<Vec<usize>>, Vec<String>)> {
    const RESIDUAL_CAP: usize = 40;
    let mut by_pattern = vec![Vec::new(); regexes.len()];
    let mut residual = Vec::new();
    let mut scratch = String::new();
    for (index, (label, h)) in hits.iter().enumerate() {
        scratch.clear();
        write_platform_label(&mut scratch, label.as_str());
        let _ = write!(scratch, ":{}:{}", h.line, h.text);
        let texts = candidate_match_texts(&scratch);
        let mut hit_any = false;
        for (i, re) in regexes.iter().enumerate() {
            let matched = re.is_match(texts[0]);
            if texts[1..].iter().any(|t| re.is_match(t) != matched) {
                return None;
            }
            if matched {
                by_pattern[i].push(index);
                hit_any = true;
            }
        }
        if !hit_any && residual.len() < RESIDUAL_CAP {
            residual.push(scratch.clone());
        }
    }
    Some((by_pattern, residual))
}

/// grep-request.mjs `resolveGrepRequest`: the non-empty patterns in NFC (`normalizeSearchPattern`), each once
/// (`uniqueStrings`), at most the first 10 (`capGrepPatterns`, `GREP_PATTERN_ARRAY_CAP`); past 10 the answer opens with
/// `[capped at 10 of N patterns]` (search-input-helpers.mjs `capPatternList`).
fn pattern_list(requested: &[String]) -> (Vec<String>, String) {
    use unicode_normalization::UnicodeNormalization;
    const CAP: usize = 10;
    let mut list: Vec<String> = Vec::new();
    for p in requested.iter().filter(|p| !p.is_empty()).map(|p| p.nfc().collect::<String>()) {
        if !list.contains(&p) {
            list.push(p);
        }
    }
    let total = list.len();
    if total <= CAP {
        return (list, String::new());
    }
    list.truncate(CAP);
    (list, format!("[capped at {CAP} of {total} patterns]\n"))
}

/// ripgrep's `-e p1 -e p2 …`: one regex, a line kept when any pattern matches it.
fn combined_regex(patterns: &[String]) -> String {
    patterns.iter().map(|p| format!("(?:{p})")).collect::<Vec<_>>().join("|")
}

fn escape_glob(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '{' | '}' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Path prefix for grep results: the search path as given (`./` for the cwd).
fn grep_display_root(raw: &str, root: &AbsPath, cwd: &AbsPath) -> String {
    let given = raw.trim().replace('\\', "/");
    let under_cwd = Path::new(raw.trim()).is_absolute().then(|| root.as_path().strip_prefix(cwd.as_path()).ok().map(fwd)).flatten();
    let shown = match under_cwd {
        Some(rel) if rel.is_empty() => ".".to_owned(),
        Some(rel) => rel,
        None => given,
    };
    let shown = shown.trim_end_matches('/').trim_start_matches("./");
    if shown.is_empty() { ".".to_owned() } else { shown.to_owned() }
}

/// A combined scan's or a prefilter's failure declines it, as Node's callers catch it (`streamCombinedLines`,
/// `fanoutPrefilterCandidates`, `runCombinedPathFanout`); a cancel ends the call, and so does a refusal at admission: the
/// search never started, the budget is spent waiting, and another strategy would be a second search on no budget. (Node
/// swallowed it and ran the per-pattern greps; that is a decided departure, listed in `departures.json`.)
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn declined_on_failure<T>(outcome: Result<T, ToolError>) -> Result<Option<T>, ToolError> {
    match outcome {
        Ok(value) => Ok(Some(value)),
        Err(e) if matches!(e.code, ToolErrorCode::Cancelled) || refused_with(&e).is_some_and(|reason| reason.starts_with(BROAD_REFUSALS[0])) => Err(e),
        Err(_) => Ok(None),
    }
}

struct Scanned {
    hits: Vec<(Label, Hit)>,
    retained: Option<RetainedMeta>,
    budget_exceeded: bool,
    complete: bool,
    timed_out: bool,
    scan_errors: usize,
    binary_skipped: usize,
    binary_matched: Option<String>,
    error: String,
    single_file: bool,
    bad_pattern: bool,
}

impl Scanned {
    /// A scan answered by `error` alone, with no hits.
    fn error(error: String) -> Self {
        Self {
            hits: Vec::new(),
            retained: None,
            budget_exceeded: false,
            complete: true,
            timed_out: false,
            scan_errors: 0,
            binary_skipped: 0,
            binary_matched: None,
            error,
            single_file: false,
            bad_pattern: false,
        }
    }
}

/// The deadline can expire while waiting for a producer, not only while scanning.
const TIMEOUT_WARNING: &str = "\n[warning] search deadline reached; partial results shown.";

/// grep-output.mjs `grepPartialWarning` for an incomplete scan: a timed-out one, else one with files it could not read.
/// Their count reaches it as `rgStderr` only through a windowed stream (native-search-client.mjs:888-892,
/// `runRgWindowedLines`); `runRg`'s answer (an unlimited listing, a file list, counts) carries none
/// (native-search-runner.mjs:39-44). Node keeps the first 300 characters of `rgStderr`, which this count never reaches.
fn partial_warning(timed_out: bool, scan_errors: usize, streamed: bool) -> String {
    if timed_out || scan_errors == 0 {
        return TIMEOUT_WARNING.to_owned();
    }
    if !streamed {
        return "\n[warning] rg exit 2 (partial results)".to_owned();
    }
    format!("\n[warning] rg exit 2 (partial results): {scan_errors} file(s) could not be read (permission or I/O error); matches from those files are missing")
}

static CONTEXT_HEADER: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"^# ([^\n\r\u{2028}\u{2029}]*):([0-9]+) \[lines ([0-9]+)-([0-9]+)\]$").expect("a fixed pattern"));
static MATCH_PREFIX: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r":([0-9]+):|-([0-9]+)-").expect("a fixed pattern"));

/// Node `splitGrepLinePrefix` of a match line: its path and line number when the first
/// `:N:`/`-N-` marker (past a drive letter) is a match marker.
fn match_line_key(line: &str) -> Option<String> {
    let from = if line.len() >= 2 && line.as_bytes()[0].is_ascii_alphabetic() && line.as_bytes()[1] == b':' { 2 } else { 0 };
    let marker = MATCH_PREFIX.captures(&line[from..])?;
    let end = from + marker.get(0)?.start();
    // Only a `:N:` marker is a match line; `-N-` is a context line.
    let number = marker.get(1)?.as_str().parse::<u64>().ok()?;
    (end > 0).then(|| format!("{}\0{number}", &line[..end]))
}

/// Node `dedupeFanoutMatchLines`: drops a numbered match line or a whole context block (keyed by
/// its header's path and match line) an earlier pattern's section already showed. When every match
/// in a section was already shown above, keeps a summary line so the pattern does not vanish.
fn dedupe_fanout_match_lines(body: &str, seen: &mut std::collections::HashSet<String>) -> String {
    if body.starts_with("Error:") {
        return body.to_owned();
    }
    let mut out = String::new();
    let mut bracketed: Vec<&str> = Vec::new();
    let (mut kept, mut dropped) = (0usize, 0usize);
    let mut first = true;
    let push_line = |out: &mut String, line: &str, first: &mut bool| {
        if !*first {
            out.push('\n');
        }
        *first = false;
        out.push_str(line);
    };
    let mut lines = body.split('\n');
    let mut file = "";
    let mut file_shown = false;
    while let Some(line) = lines.next() {
        let header = CONTEXT_HEADER.captures(line).and_then(|c| {
            let n = |k: usize| c.get(k)?.as_str().parse::<u64>().ok();
            let (at, start, end) = (n(2)?, n(3)?, n(4)?);
            let path = c.get(1)?.as_str();
            if !path.is_empty() {
                file = path;
                file_shown = false;
            }
            (!file.is_empty() && start >= 1 && end >= start && (start..=end).contains(&at)).then(|| (format!("{file}\0{at}"), end - start + 1))
        });
        if let Some((key, rows)) = header {
            let duplicate = !seen.insert(key);
            if duplicate {
                dropped += 1;
            } else {
                kept += 1;
                if !file_shown && let Some(rest) = line.strip_prefix("# :") {
                    push_line(&mut out, &format!("# {file}:{rest}"), &mut first);
                } else {
                    push_line(&mut out, line, &mut first);
                }
                file_shown = true;
            }
            for _ in 0..rows {
                let Some(next_line) = lines.next() else { break };
                if !duplicate {
                    push_line(&mut out, next_line, &mut first);
                }
            }
            continue;
        }
        if let Some(key) = match_line_key(line) {
            if !seen.insert(key) {
                dropped += 1;
                continue;
            }
            kept += 1;
        } else if line.starts_with('[') {
            bracketed.push(line);
        }
        push_line(&mut out, line, &mut first);
    }
    if kept == 0 && dropped > 0 {
        let mut summary = format!("({dropped} match{}, shown above)", if dropped == 1 { "" } else { "es" });
        for line in bracketed {
            summary.push('\n');
            summary.push_str(line);
        }
        return summary;
    }
    out
}

/// The axis of a grep fan-out (Node `formatGrepFanoutSections`' `dimension`).
#[derive(Clone, Copy, PartialEq)]
enum Fanout {
    Pattern,
    Path,
}

/// Node `formatGrepFanoutSections`: `# grep pattern:"x"` (or `# grep <path>`) sections; the patterns or paths that
/// matched nothing named in one closing `(no matches) patterns=[…]` / `paths=[…]` line (bare when all missed); for
/// patterns, one missing path answered once.
fn fanout_sections(dimension: Fanout, patterns: &[String], bodies: &[String]) -> String {
    const MISSING: &str = "Error: path does not exist:";
    let by_pattern = dimension == Fanout::Pattern;
    if by_pattern && bodies.len() > 1 && bodies[0].starts_with(MISSING) && bodies.iter().all(|b| *b == bodies[0]) {
        return bodies[0].clone();
    }
    let mut parts = Vec::new();
    let (mut missed, mut partial_missed) = (Vec::new(), Vec::new());
    let mut i = 0;
    while i < patterns.len() {
        let body = &bodies[i];
        let item = if by_pattern { patterns[i].clone() } else { super::super::patch_guard::normalize_output_path(&patterns[i]) };
        if by_pattern && body.starts_with(MISSING) {
            let mut grouped = vec![patterns[i].clone()];
            while i + 1 < patterns.len() && bodies[i + 1] == *body {
                i += 1;
                grouped.push(patterns[i].clone());
            }
            let label = if grouped.len() > 1 {
                format!("patterns:{}", serde_json::to_string(&grouped).unwrap_or_default())
            } else {
                format!("pattern:{}", serde_json::to_string(&grouped[0]).unwrap_or_default())
            };
            parts.push(format!("# grep {label}\n{body}"));
        } else if *body == no_matches(true) {
            missed.push(item);
        } else if *body == no_matches(false) {
            partial_missed.push(item);
        } else if !body.trim().is_empty() {
            let label = if by_pattern { format!("pattern:{}", serde_json::to_string(&item).unwrap_or_default()) } else { item };
            parts.push(format!("# grep {label}\n{body}"));
        }
        i += 1;
    }
    let plural = if by_pattern { "patterns" } else { "paths" };
    for (items, complete) in [(missed, true), (partial_missed, false)] {
        if items.is_empty() {
            continue;
        }
        let scope = if items.len() == patterns.len() { String::new() } else { format!(" {plural}={}", serde_json::to_string(&items).unwrap_or_default()) };
        parts.push(format!("{}{scope}", no_matches(complete)));
    }
    parts.join("\n\n")
}

struct ByteLen(usize);

impl std::fmt::Write for ByteLen {
    fn write_str(&mut self, s: &str) -> std::fmt::Result {
        self.0 += s.len();
        Ok(())
    }
}

fn write_paging_notice(out: &mut impl std::fmt::Write, shown: usize, total: usize, complete: bool, offset: usize, next: usize) {
    if shown == 0 {
        let _ = if complete {
            write!(out, "[0 of {total} shown; offset:{offset} past end]")
        } else {
            write!(out, "[0 shown, results partial; offset:{offset} beyond streamed window; narrow path/glob/pattern]")
        };
        return;
    }
    let _ = if complete {
        write!(out, "\n[{shown} of {total} shown; offset:{next} for the rest]")
    } else {
        write!(out, "\n[{shown} shown, more exist; offset:{next} for the rest]")
    };
}

fn paging_notice_len(shown: usize, total: usize, complete: bool, offset: usize, next: usize) -> usize {
    let mut len = ByteLen(0);
    write_paging_notice(&mut len, shown, total, complete, offset, next);
    len.0
}

fn no_matches(complete: bool) -> String {
    format!("(no matches{})", if complete { "" } else { " in partial results" })
}

fn mode_of(args: &JsonValue) -> Mode {
    match arg_str(args, "mode") {
        Some("files") => Mode::Files,
        Some("count") => Mode::Count,
        _ => Mode::Content,
    }
}

/// arg-guard.mjs `hasUnsupportedRipgrepRegex`: a lookaround or a backreference.
static UNSUPPORTED_REGEX: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"\(\?(?:[=!]|<[=!])|\\[1-9]").expect("a fixed pattern"));

/// Explicit opt-in multiline mode (`multiline: true`).
fn multiline_mode(args: &JsonValue) -> bool {
    arg_bool(args, "multiline")
}

/// Whether `pattern` contains a literal newline or an unescaped `\n` escape.
fn has_regex_newline(pattern: &str) -> bool {
    let bytes = pattern.as_bytes();
    bytes.contains(&b'\n') || bytes.iter().enumerate().any(|(at, &b)| b == b'n' && bytes[..at].iter().rev().take_while(|&&c| c == b'\\').count() % 2 == 1)
}

/// One grep's hits over its roots: whether the scan finished, the roots' errors (`all_bad`: every one a refused
/// pattern), and whether the one root is a file.
struct Collected {
    all: Vec<(Label, Hit)>,
    retained: Option<RetainedMeta>,
    complete: bool,
    /// A root's scan reached its soft deadline.
    timed_out: bool,
    /// Files the roots' scans could not read.
    scan_errors: usize,
    binary_skipped: usize,
    binary_matched: Vec<String>,
    errors: Vec<String>,
    single: bool,
    all_bad: bool,
}

impl Collected {
    /// Its answer is a bare no-match.
    fn found_nothing(&self) -> bool {
        !self.had_any_hits() && self.errors.is_empty() && self.complete && self.binary_matched.is_empty() && self.binary_skipped == 0
    }

    fn had_any_hits(&self) -> bool {
        !self.all.is_empty() || self.retained.is_some_and(|r| r.skipped > 0)
    }
}

/// The sections a grouped answer has no room for: `number (matches)` each, and those that failed, by their error.
#[derive(Default)]
struct Unshown {
    found: Vec<String>,
    failed: Vec<(String, Vec<usize>)>,
}

impl Unshown {
    fn is_empty(&self) -> bool {
        self.found.is_empty() && self.failed.is_empty()
    }

    fn push(&mut self, SectionHits { place, found, window, totals, .. }: &SectionHits, mode: Mode) {
        let error = match found {
            Ok(found) if found.had_any_hits() || found.errors.is_empty() => {
                let stopped = *totals == Totals::Streamed && window.stream_bound(mode).is_some_and(|bound| found.all.len() >= bound);
                let more = stopped || !found.complete || !found.errors.is_empty() || found.retained.is_some_and(|r| r.has_more);
                let before = if found.retained.is_some() { 0 } else { window.offset };
                self.found.push(format!("{} ({}{})", place.section, found.all.len().saturating_sub(before), if more { "+" } else { "" }));
                return;
            }
            Ok(found) => found.errors.join(" "),
            Err(e) => e.message_for_model.clone(),
        };
        let error = error.split_whitespace().collect::<Vec<_>>().join(" ");
        let short = super::super::common::byte_prefix(&error, GROUPED_ERROR_MAX);
        let shown = if short.len() < error.len() { format!("{short}…") } else { error };
        match self.failed.iter_mut().find(|(text, _)| *text == shown) {
            Some((_, sections)) => sections.push(place.section),
            None => self.failed.push((shown, vec![place.section])),
        }
    }

    fn write(&self, offset: usize) -> Vec<String> {
        let mut parts = Vec::new();
        if !self.found.is_empty() {
            parts.push(format!(
                "[{} more sections, each by the same grep call + {{\"section\":N,\"offset\":{offset}}}, N (matches): {}]",
                self.found.len(),
                self.found.join(", ")
            ));
        }
        for (error, sections) in &self.failed {
            let sections: Vec<String> = sections.iter().map(usize::to_string).collect();
            parts.push(format!("[failed sections {}: {error}]", sections.join(", ")));
        }
        parts
    }
}

fn sort_hits(all: &mut Vec<(Label, Hit)>, mode: Mode) {
    if mode == Mode::Count {
        // Display paths can be lossy (including Unix backslashes). The absolute path still identifies the file.
        all.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.path.as_path().cmp(b.1.path.as_path())));
        all.dedup_by(|a, b| a.0 == b.0 && a.1.path == b.1.path);
    } else {
        all.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.line.cmp(&b.1.line)));
        all.dedup_by(|a, b| a.0 == b.0 && a.1.line == b.1.line);
    }
}

/// What one section's rendering delivered: its text, how many whole results, and where the next begins when the byte
/// cap or the result limit cut it (`None`: nothing was left behind). `oversize`: its first result alone passes the cap,
/// so none is shown; it is named, and `next` is the result after it.
struct Paged {
    text: String,
    next: Option<usize>,
    delivered: usize,
    oversize: bool,
    /// The byte cap, not the result limit, left `next` behind.
    by_cap: bool,
}

impl Paged {
    /// An answer with no results of its own (an error): nothing delivered, nothing left.
    fn whole(text: String) -> Self {
        Self { text, next: None, delivered: 0, oversize: false, by_cap: false }
    }

    /// A page of `window` over `available` results after its offset, rendered as the window gave it: the results it
    /// delivered, and the offset of the first one the limit left behind.
    fn of(text: String, window: &Window, available: usize) -> Self {
        let delivered = available.min(window.limit);
        let next = (available > window.limit).then(|| window.offset + window.limit);
        Self { text, next, delivered, oversize: false, by_cap: false }
    }
}

/// `path` and line of a rendered result's first line (`# path:line [lines a-b]` or `path:line:text`).
fn unit_location(first: &str) -> Option<(String, u64)> {
    static LOCATION: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^(?:# )?(.+?):([0-9]+)(?:[: ]|$)").expect("a fixed pattern"));
    let found = LOCATION.captures(first)?;
    Some((found[1].to_owned(), found[2].parse().ok()?))
}

/// What an [`oversize_notice`] says of the result, before the cap it passes.
const OVERSIZE_MARK: &str = "alone is larger than the";

/// What a renderer's paging notice says (`offset:N for the rest`): a section that stopped before its results did.
const PAGED_MARK: &str = " for the rest";

/// Whether `text` is longer than what reaches the model inline.
fn past_inline(text: &str) -> bool {
    text.len() > super::super::view::GREP_INLINE_MAX && text.encode_utf16().count() > super::super::view::GREP_INLINE_MAX
}

/// The sections of a call: its paths, each with its patterns when they are searched one by one (content mode).
fn section_count(args: &JsonValue) -> usize {
    let (patterns, _) = pattern_list(&arg_strings(args, "pattern"));
    let per_path = if patterns.len() > 1 && mode_of(args) == Mode::Content { patterns.len() } else { 1 };
    path_list(args).len().max(1) * per_path
}

/// Whether a section of an assembled answer (each opens with its `# grep` header) passes its share of the call's cap.
fn section_over(text: &str, cap: usize) -> bool {
    text.split("\n\n# grep ").any(|section| section.len() > cap)
}

/// The answer when the first result after the offset is larger than the cap by itself: it is named, and read directly. A
/// section of a compound answer goes on after it with its cursor.
pub(in crate::fs) fn oversize_notice(cap: usize, offset: usize, first: &str, at: Option<(String, u64)>) -> String {
    let shown: String = first.chars().take(160).collect();
    let read = at
        .map(|(path, line)| format!(" Read it with read {}.", serde_json::json!({ "file_path": path, "offset": line.saturating_sub(3).max(1), "limit": 9 })))
        .unwrap_or_default();
    format!("[result {offset} {OVERSIZE_MARK} {} response limit, so none is shown here: {shown}…]{read}", format_cap_size(cap))
}

/// One call's page: `limit` (`usize::MAX` for none) and `offset` count matches, files or count rows; `context` is the
/// explicit window (none is automatic, both sides zero for bare match lines).
#[derive(Clone, Copy)]
struct Window {
    limit: usize,
    offset: usize,
    context: Option<Span>,
    /// `-i`: the anchors' branch ranking matches case-insensitively, as the scan did.
    case_insensitive: bool,
    /// Explicit positive limit that was clamped to `GREP_CONTEXT_LIMIT_MAX` in context mode.
    clamped_from: Option<usize>,
}

impl Window {
    fn of(args: &JsonValue, mode: Mode) -> Self {
        let offset = arg_u64(args, "offset").unwrap_or(0) as usize;
        let radius = arg_u64(args, "context");
        let before = arg_u64(args, "-B").or(radius);
        let after = arg_u64(args, "-A").or(radius);
        let context = if arg_bool(args, "-o") {
            BARE
        } else {
            before.or(after).map(|_| Span { before: before.unwrap_or(0).min(200), after: after.unwrap_or(0).min(200) })
        };
        let with_context = mode == Mode::Content && context != BARE;
        let (limit, clamped_from) = match arg_u64(args, "limit") {
            Some(0) => (usize::MAX, None),
            Some(n) if with_context && (n as usize) > GREP_CONTEXT_LIMIT_MAX => (GREP_CONTEXT_LIMIT_MAX, Some(n as usize)),
            Some(n) => (n as usize, None),
            None => (env_default_limit("MIXDOG_GREP_DEFAULT_HEAD_LIMIT", GREP_DEFAULT_LIMIT), None),
        };
        Self { limit, offset, context, case_insensitive: args.get("-i") == Some(&JsonValue::Bool(true)), clamped_from }
    }

    /// search-grep-tool.mjs:431 `anchorCap`: the matches the adaptive renderer is fed, `min(4000, max(200, offset +
    /// limit + 4))`, 4000 when unlimited.
    fn anchor_cap(&self) -> usize {
        if self.limit == usize::MAX {
            return 4000;
        }
        self.offset.saturating_add(self.limit).saturating_add(4).clamp(200, 4000)
    }

    /// What one path's scan keeps (the native server's `collect_until`, `limit + offset + 1`): the anchor stream past
    /// its cap, a limited bare listing past its page (`runRgWindowedLines`); an unlimited listing, a file list and
    /// counts read every hit (`runRg`).
    fn stream_bound(&self, mode: Mode) -> Option<usize> {
        match mode {
            Mode::Content if self.context != BARE => Some(self.anchor_cap() + 1),
            Mode::Content if self.limit != usize::MAX => Some(self.offset.saturating_add(self.limit).saturating_add(1)),
            _ => None,
        }
    }
}

/// One section of a call over several paths or patterns, searched and not yet rendered.
struct SectionHits {
    place: Place,
    label: String,
    found: Result<Collected, ToolError>,
    pattern: String,
    window: Window,
    totals: Totals,
}

/// How a rendering ends where its results do not.
#[derive(Clone, Copy, PartialEq)]
enum Cut {
    /// The call's one page.
    Page,
    /// A section of a compound answer, whose cursor, written by the caller, names the offset of the first result not
    /// delivered: a prefix of its results whatever left some behind (the limit, the context budget or the byte cap).
    Section,
    /// Matching lines spread over the files, with their own cursors, which name this section of the call.
    Grouped(Option<Place>),
}

/// Where a section stands in its call, and in the same call over a single path (`None`: that call has one section).
#[derive(Clone, Copy, PartialEq)]
struct Place {
    section: usize,
    in_one_path: Option<usize>,
    /// No other section shares the answer.
    alone: bool,
}

/// Whether a section's hits are a stream one path's scan cut at its window (the single-path grep), or every hit of a
/// combined scan that finished inside its cap (`runCombinedPathFanout`, whose bodies pass `totalKnown: true`).
#[derive(Clone, Copy, PartialEq)]
enum Totals {
    Streamed,
    Combined,
}

#[derive(Clone, Copy)]
struct Shape {
    mode: Mode,
    /// A file operand's bare lines carry no path (`filenameOmitted`).
    single: bool,
    /// A section of a several-pattern answer: bare lines keep their path, ungrouped.
    fanout: bool,
    /// The scan finished (no deadline).
    complete: bool,
    totals: Totals,
}

struct PageRender<'a> {
    all: &'a [(Label, Hit)],
    after_hits: &'a [(Label, Hit)],
    available: usize,
    had_any_hits: bool,
    errors: &'a [String],
    shape: Shape,
    pattern: &'a str,
    budget: usize,
    partial: &'a str,
    binary_matched: &'a [String],
    binary_note: &'a str,
    /// A file list's rows in the order it shows them ([`file_rows`]), ordered once for every rendering of the page.
    files: Option<FileRows<'a>>,
    /// Count rows ordered once for every rendering of the page.
    counts: Option<CountRows<'a>>,
}

impl PageRender<'_> {
    fn write_tail(&self, out: &mut impl std::fmt::Write) {
        for p in self.binary_matched {
            let _ = write!(out, "\n{p}: binary file matches (text:true searches binary files)");
        }
        for e in self.errors {
            let _ = out.write_char('\n');
            let _ = out.write_str(e);
        }
        let _ = out.write_str(self.partial);
        let _ = out.write_str(self.binary_note);
    }

    fn tail_len(&self) -> usize {
        let mut len = ByteLen(0);
        self.write_tail(&mut len);
        len.0
    }

    fn compose_binary_only(&self) -> String {
        let mut text = String::new();
        for (i, p) in self.binary_matched.iter().enumerate() {
            if i > 0 {
                text.push('\n');
            }
            let _ = write!(text, "{p}: binary file matches (text:true searches binary files)");
        }
        for e in self.errors {
            text.push('\n');
            text.push_str(e);
        }
        text.push_str(self.partial);
        text.push_str(self.binary_note);
        text
    }

    fn compose_non_adaptive(&self, window: Window, exact_len: usize) -> String {
        if !self.had_any_hits && !self.binary_matched.is_empty() {
            return self.compose_binary_only();
        }
        let mut text = match (&self.files, &self.counts) {
            (Some(rows), _) => files_body_with_cap(rows, &window, self.shape, exact_len),
            (_, Some(rows)) => count_body_from_rows(rows, &window, self.shape.complete, exact_len),
            _ => bare_body_from_after(self.after_hits, self.available, &window, self.shape, exact_len),
        };
        self.write_tail(&mut text);
        text
    }

    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn compose_adaptive(&self, io: GrepIo<'_>, window: Window, prefix: bool) -> Result<(String, Option<usize>), ToolError> {
        if !self.had_any_hits && !self.binary_matched.is_empty() {
            return Ok((self.compose_binary_only(), None));
        }
        let (mut text, trimmed_to) = adaptive_body(io, self.all, &window, self.shape, self.pattern, self.budget, prefix).await?;
        self.write_tail(&mut text);
        Ok((text, trimmed_to))
    }

    /// The window's matches by file, within `cap` bytes: each file with its number of matches and its first matching lines,
    /// one more line of every file in turn. The files not named are the last ones, so one offset continues them; a
    /// named file is continued by a search of that file alone. The last file, when the scan may have stopped inside it, is
    /// continued by the page's offset instead, so no two calls name the same match. One file is named whatever `cap`, and
    /// an answer of one section shows or names one line at least: every call named goes further.
    fn compose_grouped(&self, window: Window, cap: usize, place: Option<Place>, before_first: usize) -> Paged {
        let mut taken = self.after_hits.len().min(window.limit);
        if window.context != BARE && self.shape.totals == Totals::Streamed {
            taken = taken.min(window.anchor_cap().saturating_sub(window.offset));
        }
        let (page, beyond) = self.after_hits.split_at(taken);
        let streamed_anchors = window.context != BARE && self.shape.totals == Totals::Streamed;
        let anchors_end = window.anchor_cap();
        // No offset with context goes past the anchors' cap.
        let capped = streamed_anchors && !beyond.is_empty() && window.offset + taken >= anchors_end;
        let more = self.available > taken || !self.shape.complete;
        let same_file = |a: &(Label, Hit), b: &(Label, Hit)| a.0 == b.0 && a.1.path == b.1.path;
        let groups: Vec<&[(Label, Hit)]> = page.chunk_by(same_file).collect();
        // The scan may have stopped inside the page's last file.
        let open = more && beyond.first().is_none_or(|next| page.last().is_some_and(|last| same_file(last, next)));
        let named_section = place.map(|p| format!("\"section\":{},", p.section)).unwrap_or_default();
        // Spelled out for a call with one section too: the call it is added to may be of another section.
        let file_section = place.map(|p| format!("\"section\":{},", p.in_one_path.unwrap_or(0))).unwrap_or_default();
        let plus = if more { "+" } else { "" };
        let mut lead = format!("[{taken}{plus} matches in {}{plus} files, too long to show whole: the first matching lines of each file", groups.len());
        if window.context != BARE {
            lead.push_str(", without context");
        }
        lead.push_str(". The rest of a file: same grep call + ");
        let _ = write!(lead, "{{\"path\":that file,{file_section}\"offset\":…}} as given at it]");
        let head = |out: &mut String, at: usize, shown: usize| {
            let (count, plus) = (groups[at].len(), if open && at + 1 == groups.len() { "+" } else { "" });
            if !self.shape.single {
                let _ = write!(out, "# {} ", groups[at][0].0.as_str());
            }
            let _ = if shown == count || !plus.is_empty() {
                write!(out, "[{}{count}{plus} hits]", if shown == count { String::new() } else { format!("{shown}/") })
            } else {
                let earlier = if at == 0 { before_first } else { 0 };
                write!(out, "[{shown}/{count} hits, rest offset:{}]", earlier + shown)
            };
        };
        let end = |listed: usize, next: usize| {
            let cursor = format!("same grep call + {{{named_section}\"offset\":{next}}}]");
            match groups.len() - listed {
                0 if capped && next >= anchors_end => String::new(),
                0 if more => format!("\n[more matches: {cursor}"),
                0 => String::new(),
                files => format!("\n[{}{plus} more matches in {files}{plus} more files: {cursor}", window.offset + taken - next),
            }
        };
        // Every size below is an upper bound: the widest a file's line gets, and the longest closing notice.
        let widest = window.offset + taken;
        let mut left = cap.saturating_sub(lead.len() + self.tail_len() + end(0, widest).len() + 2 * decimal_len(widest));
        // How many lines each named file shows.
        let mut files: Vec<usize> = Vec::new();
        let mut next = window.offset;
        for group in &groups {
            let label = if self.shape.single { 0 } else { group[0].0.len() + 3 };
            let cost = label + "\n[/+ hits, rest offset:]".len() + 2 * decimal_len(group.len()) + decimal_len(widest);
            if cost > left && !files.is_empty() {
                break;
            }
            left = left.saturating_sub(cost);
            files.push(0);
            next += group.len();
        }
        let mut rows: Vec<String> = vec![String::new(); files.len()];
        let mut turn: Vec<usize> = (0..files.len()).collect();
        while !turn.is_empty() {
            turn.retain(|&at| {
                let Some((_, hit)) = groups[at].get(files[at]) else { return false };
                let line = format!("\n{}\t{}", hit.line, hit.text);
                if line.len() > left {
                    return false;
                }
                left -= line.len();
                rows[at].push_str(&line);
                files[at] += 1;
                true
            });
        }
        if files == [0] && place.is_none_or(|p| p.alone) {
            let (label, hit) = &groups[0][0];
            rows[0] = if hit.text.len() <= GROUPED_SECTIONS_MAX - GROUPED_MAX_BYTES {
                format!("\n{}\t{}", hit.line, hit.text)
            } else {
                let read = serde_json::json!({ "file_path": label.as_str(), "offset": hit.line, "limit": 1 });
                format!("\n[line {} is too long to show; read it with read {read}]", hit.line)
            };
            files[0] = 1;
        }
        if open && files.len() == groups.len() {
            let last = files.len() - 1;
            next = next - groups[last].len() + files[last];
        }
        let mut text = lead;
        for (at, (&shown, rows)) in files.iter().zip(&rows).enumerate() {
            text.push('\n');
            head(&mut text, at, shown);
            text.push_str(rows);
        }
        text.push_str(&end(files.len(), next));
        if capped {
            text.push_str(&anchor_cap_warning(anchors_end));
        }
        self.write_tail(&mut text);
        Paged { text, next: None, delivered: files.iter().sum(), oversize: false, by_cap: true }
    }

    /// Zero-allocation exact length check for non-adaptive modes (`bare`, `files`, `count`).
    /// Returns `(whole_window_fits, whole_window_len, best_cut_count_and_len)`.
    fn measure_non_adaptive(&self, window: Window, upper: usize, cap: usize, tail_len: usize, fixed_extra: usize) -> (bool, usize, Option<(usize, usize)>) {
        let mut best_cut: Option<(usize, usize)> = None;
        match (&self.files, &self.counts) {
            (Some(files), _) => {
                let after = files.rows.get(window.offset..).unwrap_or(&[]);
                let max_k = upper.min(after.len());
                let total_after = files.total.saturating_sub(window.offset);
                let mut body_len = 0usize;
                for (idx, row) in after[..max_k].iter().enumerate() {
                    let k = idx + 1;
                    body_len += usize::from(idx > 0) + row.len();
                    let remaining = total_after.saturating_sub(k);
                    let notice_len = if remaining > 0 || !self.shape.complete {
                        paging_notice_len(k, window.offset + total_after, self.shape.complete, window.offset, window.offset + k)
                    } else {
                        0
                    };
                    let total_len = body_len + notice_len + tail_len;
                    if k == upper {
                        if total_len <= cap {
                            return (true, total_len, best_cut);
                        }
                    } else if total_len <= cap {
                        best_cut = Some((k, total_len));
                    }
                    if body_len + tail_len > cap {
                        break;
                    }
                }
            }
            (_, Some(counts)) => {
                let after = counts.rows.get(window.offset..).unwrap_or(&[]);
                let max_k = upper.min(after.len());
                let total_after = counts.total_files.saturating_sub(window.offset);
                let mut body_len = 0usize;
                for (idx, (label, count)) in after[..max_k].iter().enumerate() {
                    let k = idx + 1;
                    body_len += usize::from(idx > 0) + label.len() + 1 + decimal_len_u64(*count);
                    let remaining = total_after.saturating_sub(k);
                    let notice_len = if remaining > 0 || !self.shape.complete {
                        paging_notice_len(k, window.offset + total_after, self.shape.complete, window.offset, window.offset + k)
                    } else {
                        0
                    };
                    let total_len = body_len + notice_len + fixed_extra + tail_len;
                    if k == upper {
                        if total_len <= cap {
                            return (true, total_len, best_cut);
                        }
                    } else if total_len <= cap {
                        best_cut = Some((k, total_len));
                    }
                    if body_len + fixed_extra + tail_len > cap {
                        break;
                    }
                }
            }
            _ => {
                let max_k = upper.min(self.after_hits.len());
                let mut state = BareLenState::new(self.shape);
                for (idx, (label, hit)) in self.after_hits[..max_k].iter().enumerate() {
                    let k = idx + 1;
                    let body_len = state.push(label.as_str(), hit);
                    if k == upper {
                        let known =
                            self.shape.complete && (self.shape.totals == Totals::Combined || window.limit == usize::MAX || self.available <= window.limit);
                        let notice_len = if self.available > k || !known {
                            paging_notice_len(k, window.offset + self.available, known, window.offset, window.offset + k)
                        } else {
                            0
                        };
                        let total_len = body_len + notice_len + tail_len;
                        if total_len <= cap {
                            return (true, total_len, best_cut);
                        }
                    } else {
                        let known = self.shape.complete && self.shape.totals == Totals::Combined;
                        let notice_len = paging_notice_len(k, window.offset + self.available, known, window.offset, window.offset + k);
                        let total_len = body_len + notice_len + tail_len;
                        if total_len <= cap {
                            best_cut = Some((k, total_len));
                        }
                    }
                    if body_len + tail_len > cap {
                        break;
                    }
                }
            }
        }
        (false, 0, best_cut)
    }

    /// Renders the full non-adaptive `window` only if its exact byte length fits within `cap`.
    /// Returns `None` without allocating the body if it exceeds `cap`.
    fn render_if_fits(&self, window: Window, cap: usize) -> Option<String> {
        if (!self.had_any_hits && !self.binary_matched.is_empty()) || self.available == 0 {
            let text = self.compose_non_adaptive(window, 0);
            return (!section_over(&text, cap)).then_some(text);
        }
        let upper = if window.limit == usize::MAX { self.available } else { window.limit.min(self.available) };
        let tail_len = self.tail_len();
        let fixed_extra = match &self.counts {
            Some(c) => count_summary_len(c.total_matches, c.total_files),
            None => 0,
        };
        let (whole_fits, whole_len, _) = self.measure_non_adaptive(window, upper, cap, tail_len, fixed_extra);
        whole_fits.then(|| self.compose_non_adaptive(window, whole_len))
    }

    fn fit_non_adaptive(&self, window: Window, fit: Option<usize>) -> Paged {
        let tail_len = self.tail_len();
        if (!self.had_any_hits && !self.binary_matched.is_empty()) || self.available == 0 {
            let text = self.compose_non_adaptive(window, 0);
            if let Some(cap) = fit.filter(|cap| text.len() > *cap) {
                let first = text.lines().next().unwrap_or_default();
                let at = if self.shape.mode == Mode::Content && window.context == BARE {
                    self.after_hits.first().map(|(label, hit)| (label.as_str().to_owned(), hit.line))
                } else {
                    unit_location(first)
                };
                return Paged { text: oversize_notice(cap, window.offset, first, at), next: None, delivered: 0, oversize: true, by_cap: true };
            }
            return Paged::of(text, &window, self.available);
        }
        let upper = if window.limit == usize::MAX { self.available } else { window.limit.min(self.available) };
        let Some(cap) = fit else {
            let text = self.compose_non_adaptive(window, 0);
            return Paged::of(text, &window, self.available);
        };
        let fixed_extra = match &self.counts {
            Some(c) => count_summary_len(c.total_matches, c.total_files),
            None => 0,
        };
        let (whole_fits, whole_len, best_cut) = self.measure_non_adaptive(window, upper, cap, tail_len, fixed_extra);
        if whole_fits {
            let text = self.compose_non_adaptive(window, whole_len);
            return Paged::of(text, &window, self.available);
        }
        match best_cut {
            Some((delivered, exact_len)) => {
                let text = self.compose_non_adaptive(Window { limit: delivered, ..window }, exact_len);
                let delivered = delivered.min(self.available);
                let next = (delivered < self.available).then_some(window.offset + delivered);
                Paged { text, next, delivered, oversize: false, by_cap: delivered < upper }
            }
            None => {
                let one = self.compose_non_adaptive(Window { limit: 1, ..window }, 0);
                let first = one.lines().next().unwrap_or_default();
                let at = if self.shape.mode == Mode::Content && window.context == BARE {
                    self.after_hits.first().map(|(label, hit)| (label.as_str().to_owned(), hit.line))
                } else {
                    unit_location(first)
                };
                let next = (self.available > 1).then_some(window.offset + 1);
                Paged { text: oversize_notice(cap, window.offset, first, at), next, delivered: 0, oversize: true, by_cap: true }
            }
        }
    }
}

fn anchor_cap_warning(cap: usize) -> String {
    format!("\n[warning] anchor output capped at {cap} matches; results partial — narrow path/glob/pattern for the full match set.")
}

/// `runAdaptiveContextGrep`: the anchors after the stream's cap, whose total is known only when the stream ended inside
/// it; warns only when the requested page goes past the cap.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn adaptive_body(
    io: GrepIo<'_>,
    all: &[(Label, Hit)],
    window: &Window,
    shape: Shape,
    pattern: &str,
    budget: usize,
    prefix: bool,
) -> Result<(String, Option<usize>), ToolError> {
    let cap = match shape.totals {
        Totals::Streamed => window.anchor_cap(),
        Totals::Combined => usize::MAX,
    };
    let anchors = &all[..all.len().min(cap)];
    adaptive_body_from(io, all.len(), anchors.iter(), window, shape, pattern, budget, prefix).await
}

#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
#[allow(clippy::too_many_arguments)]
async fn adaptive_body_from<'a>(
    io: GrepIo<'_>,
    all_len: usize,
    anchors: impl Iterator<Item = &'a (Label, Hit)>,
    window: &Window,
    shape: Shape,
    pattern: &str,
    budget: usize,
    prefix: bool,
) -> Result<(String, Option<usize>), ToolError> {
    let cap = match shape.totals {
        Totals::Streamed => window.anchor_cap(),
        Totals::Combined => usize::MAX,
    };
    let known = shape.complete && all_len <= cap;
    let matches = anchors
        .map(|(label, h)| super::super::grep_context::Match { label: label.as_str(), path: h.path.as_ref(), line: h.line, text: h.text.clone() })
        .collect();
    let mut suffix = String::new();
    if let Some(requested) = window.clamped_from
        && window.limit == GREP_CONTEXT_LIMIT_MAX
        && (!known || all_len > window.offset.saturating_add(window.limit))
    {
        suffix.push_str(&format!("\n[limit clamped from {requested} to {GREP_CONTEXT_LIMIT_MAX} in context mode]"));
    }
    if shape.complete && !known && (window.limit == usize::MAX || window.offset.saturating_add(window.limit) > cap) {
        suffix.push_str(&anchor_cap_warning(cap));
    }
    let expanded = super::super::grep_context::expand(
        io,
        matches,
        pattern,
        window.case_insensitive,
        window.offset,
        window.limit,
        known,
        window.context,
        budget.saturating_sub(suffix.len()),
        prefix,
        shape.fanout,
    )
    .await?;
    let mut out = if expanded.text.is_empty() { no_matches(known) } else { expanded.text };
    out.push_str(&suffix);
    Ok((out, expanded.trimmed_to))
}

struct BareLenState<'a> {
    single: bool,
    fanout: bool,
    count: usize,
    body_len: usize,
    group_label: Option<&'a str>,
    group_count: usize,
}

impl<'a> BareLenState<'a> {
    fn new(shape: Shape) -> Self {
        Self { single: shape.single, fanout: shape.fanout, count: 0, body_len: 0, group_label: None, group_count: 0 }
    }

    fn push(&mut self, label: &'a str, hit: &Hit) -> usize {
        let idx = self.count;
        self.count += 1;
        if self.fanout {
            self.body_len += usize::from(idx > 0) + label.len() + 1 + decimal_len_u64(hit.line) + 1 + hit.text.len();
        } else if self.single {
            self.body_len += usize::from(idx > 0) + decimal_len_u64(hit.line) + 1 + hit.text.len();
        } else {
            let line_bytes = 1 + decimal_len_u64(hit.line) + 1 + hit.text.len();
            if self.group_label == Some(label) {
                let header_delta = if self.group_count == 1 { 9 } else { decimal_len(self.group_count + 1) - decimal_len(self.group_count) };
                self.group_count += 1;
                self.body_len += header_delta + line_bytes;
            } else {
                self.body_len += usize::from(idx > 0) + label.len() + line_bytes;
                self.group_label = Some(label);
                self.group_count = 1;
            }
        }
        self.body_len
    }
}

/// Bare match lines (`context: 0`): a streamed listing with a limit stopped one match past its page, so it knows its
/// total only when it ended inside the page.
fn bare_body_from_after(after: &[(Label, Hit)], available: usize, window: &Window, shape: Shape, cap_hint: usize) -> String {
    let known = shape.complete && (shape.totals == Totals::Combined || window.limit == usize::MAX || available <= window.limit);
    let shown = after.len().min(window.limit);
    let page = &after[..shown];
    let mut out = String::with_capacity(cap_hint);
    if shape.fanout {
        write_bare_fanout(&mut out, page.iter());
    } else {
        write_bare_content(&mut out, page, shape.single);
    }
    if available > page.len() || !known {
        write_paging_notice(&mut out, page.len(), window.offset + available, known, window.offset, window.offset + page.len());
    }
    empty_page(out, known, shape.totals)
}

/// An empty page is a no-match answer on its own (`grepEmptyBody`); a combined scan's section body stays empty
/// (`combinedPathBody` / `combinedPatternBody` return `formatGrepOutput`'s text as it is), so the section is left out.
fn empty_page(out: String, known: bool, totals: Totals) -> String {
    if out.is_empty() && totals == Totals::Streamed { no_matches(known) } else { out }
}

struct FileRows<'a> {
    rows: Vec<&'a str>,
    total: usize,
}

#[derive(Eq, PartialEq)]
struct FileRowRank<'a> {
    stamp: Option<u128>,
    label: &'a str,
}

impl Ord for FileRowRank<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        match (self.stamp, other.stamp) {
            (Some(a), Some(b)) => b.cmp(&a),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => Ordering::Equal,
        }
        .then_with(|| self.label.encode_utf16().cmp(other.label.encode_utf16()))
    }
}

impl PartialOrd for FileRowRank<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Zero-I/O lower-bound check: returns true when even the shortest file names in `all` exceed `cap`
/// for the requested page, regardless of mtime order.
fn files_min_body_exceeds_cap(all: &[(Label, Hit)], window: &Window, cap: usize) -> bool {
    let mut total = 0usize;
    let mut min_len = usize::MAX;
    let mut prev: Option<(&str, u64)> = None;
    for (label, h) in all {
        match &mut prev {
            Some((l, count)) if *l == label.as_str() => *count += h.count,
            _ => {
                if let Some((l, count)) = prev
                    && count > 0
                {
                    total += 1;
                    min_len = min_len.min(l.len());
                }
                prev = Some((label.as_str(), h.count));
            }
        }
    }
    if let Some((l, count)) = prev
        && count > 0
    {
        total += 1;
        min_len = min_len.min(l.len());
    }
    let upper = total.saturating_sub(window.offset).min(window.limit);
    upper > 0 && upper.saturating_mul(min_len.saturating_add(1)).saturating_sub(1) > cap
}

/// A file list's rows: one per file; on its own, newest first with the path breaking ties and files whose stat failed
/// last in path order (`orderFileListLines`); in a combined scan, in scan order. A file whose count comes to 0 is not
/// listed: grep-printer's summary printer (`PathWithMatch`) writes a path only when its first match counts (see
/// [`count_rows`]). Distinct parents are admitted once and files are stamped via non-following [`locator_mtime`];
/// only the requested page prefix is ranked when bounded.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
async fn file_rows<'a>(ctx: &ToolContext, all: &'a [(Label, Hit)], window: &Window, shape: Shape, fit: Option<usize>) -> Result<FileRows<'a>, ToolError> {
    use futures::StreamExt as _;
    let mut files: Vec<(&str, &AbsPath, u64)> = Vec::new();
    for (label, h) in all {
        match files.last_mut() {
            Some(f) if f.0 == label.as_str() => f.2 += h.count,
            _ => files.push((label.as_str(), h.path.as_ref(), h.count)),
        }
    }
    files.retain(|f| f.2 > 0);
    let total = files.len();
    if shape.totals != Totals::Streamed || total <= 1 {
        return Ok(FileRows { rows: files.into_iter().map(|(l, _, _)| l).collect(), total });
    }
    let effective_limit = match fit {
        Some(cap) => {
            let min_len = files.iter().map(|(l, _, _)| l.len()).min().unwrap_or(1);
            let max_fit = cap.saturating_add(1) / min_len.saturating_add(1);
            window.limit.min(max_fit.max(1))
        }
        None => window.limit,
    };
    let bound = window.offset.saturating_add(effective_limit);
    if bound == 0 {
        return Ok(FileRows { rows: Vec::new(), total });
    }
    let allowed_parents = super::super::common::admit_dirs(ctx, parent_dirs(files.iter().map(|(_, path, _)| *path))).await?;
    let roots = super::super::path_admit::roots_of(ctx.cwd.as_path());
    let mut top = (bound < total).then(|| Top::new(bound));
    let mut all_ranked = (bound >= total).then(|| Vec::with_capacity(total));
    {
        let mut stamped = futures::stream::iter((0..total).map(|index| {
            let (label, path, _) = files[index];
            let roots = &roots;
            let allowed_parents = &allowed_parents;
            async move {
                let stamp = locator_mtime(ctx, roots, allowed_parents, path, EntryKind::File, None).await.and_then(|(m, _)| m);
                FileRowRank { stamp, label }
            }
        }))
        .buffer_unordered(STATS_AHEAD);
        while let Some(rank) = stamped.next().await {
            if ctx.cancel.is_cancelled() {
                return Err(cancelled());
            }
            if let Some(top) = &mut top {
                top.push(rank);
            } else if let Some(all_ranked) = &mut all_ranked {
                all_ranked.push(rank);
            }
        }
    }
    let rows = match (top, all_ranked) {
        (Some(top), _) => top.sorted().into_iter().map(|r| r.label).collect(),
        (_, Some(mut all_ranked)) => {
            all_ranked.sort_unstable();
            all_ranked.into_iter().map(|r| r.label).collect()
        }
        _ => Vec::new(),
    };
    Ok(FileRows { rows, total })
}

/// A file list's page of `rows` ([`file_rows`]).
fn files_body_with_cap(files: &FileRows<'_>, window: &Window, shape: Shape, cap_hint: usize) -> String {
    let after = files.rows.get(window.offset..).unwrap_or(&[]);
    let page = &after[..after.len().min(window.limit)];
    let total_after = files.total.saturating_sub(window.offset);
    let remaining = total_after.saturating_sub(page.len());
    let mut out = String::with_capacity(cap_hint);
    for (i, row) in page.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(row);
    }
    if remaining > 0 || !shape.complete {
        write_paging_notice(&mut out, page.len(), window.offset + total_after, shape.complete, window.offset, window.offset + page.len());
    }
    empty_page(out, shape.complete, shape.totals)
}

struct CountRows<'a> {
    rows: Vec<(&'a str, u64)>,
    total_files: usize,
    total_matches: u64,
}

#[derive(Eq, PartialEq)]
struct CountRowRank<'a> {
    label: &'a str,
    index: usize,
    count: u64,
}

impl Ord for CountRowRank<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.label.encode_utf16().cmp(other.label.encode_utf16()).then(self.index.cmp(&other.index))
    }
}

impl PartialOrd for CountRowRank<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

fn write_count_summary(out: &mut impl std::fmt::Write, total: u64, files: usize) {
    let _ = write!(out, "\n[total {total} match{} across {files} file{}]", if total == 1 { "" } else { "es" }, if files == 1 { "" } else { "s" });
}

fn count_summary_len(total: u64, files: usize) -> usize {
    let mut len = ByteLen(0);
    write_count_summary(&mut len, total, files);
    len.0
}

/// `path:count` rows in path order (UTF-16 code units), keeping only the prefix that can fit `fit`
/// when bounded while computing exact totals over every matched file.
fn count_rows<'a>(all: &'a [(Label, Hit)], window: &Window, fit: Option<usize>) -> CountRows<'a> {
    let mut total_files = 0usize;
    let mut total_matches = 0u64;
    let mut min_row_len = usize::MAX;
    for (label, h) in all {
        if h.count == 0 {
            continue;
        }
        total_files += 1;
        total_matches += h.count;
        if fit.is_some() {
            min_row_len = min_row_len.min(label.len().saturating_add(1).saturating_add(decimal_len_u64(h.count)));
        }
    }
    if total_files == 0 {
        return CountRows { rows: Vec::new(), total_files: 0, total_matches: 0 };
    }
    let effective_limit = match fit {
        Some(cap) => {
            let max_fit = cap.saturating_add(1) / min_row_len.saturating_add(1);
            window.limit.min(max_fit.max(1))
        }
        None => window.limit,
    };
    let bound = window.offset.saturating_add(effective_limit);
    if bound == 0 {
        return CountRows { rows: Vec::new(), total_files, total_matches };
    }
    let rows = if bound < total_files {
        let mut top = Top::new(bound);
        for (index, (label, h)) in all.iter().enumerate() {
            if h.count > 0 {
                top.push(CountRowRank { label: label.as_str(), index, count: h.count });
            }
        }
        top.sorted().into_iter().map(|r| (r.label, r.count)).collect()
    } else {
        let mut rows: Vec<(&'a str, u64)> = Vec::with_capacity(total_files);
        for (label, h) in all {
            if h.count > 0 {
                rows.push((label.as_str(), h.count));
            }
        }
        rows.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
        rows
    };
    CountRows { rows, total_files, total_matches }
}

/// `path:count` rows in path order (code units), each file's count its lines' ([`Hit::count`]), the summary counting
/// all matched rows; with no row the summary alone. A file whose count comes to 0 has no row, as grep-printer's summary
/// printer leaves it out (serve_search/matching.rs `exclude_zero(true)`): a multi-line match whose recount, at most
/// 128 bytes past it, finds nothing.
fn count_body_from_rows(counts: &CountRows<'_>, window: &Window, complete: bool, cap_hint: usize) -> String {
    let after = counts.rows.get(window.offset..).unwrap_or(&[]);
    let page = &after[..after.len().min(window.limit)];
    let total_after = counts.total_files.saturating_sub(window.offset);
    let remaining = total_after.saturating_sub(page.len());
    let mut out = String::with_capacity(cap_hint);
    for (i, (p, n)) in page.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let _ = write!(out, "{p}:{n}");
    }
    if remaining > 0 || !complete {
        write_paging_notice(&mut out, page.len(), window.offset + total_after, complete, window.offset, window.offset + page.len());
    }
    write_count_summary(&mut out, counts.total_matches, counts.total_files);
    out
}

#[cfg(test)]
fn count_body(all: &[(Label, Hit)], window: &Window, complete: bool) -> String {
    let rows = count_rows(all, window, None);
    count_body_from_rows(&rows, window, complete, 0)
}

fn write_bare_fanout<'a>(out: &mut String, page: impl Iterator<Item = &'a (Label, Hit)>) {
    for (i, (label, h)) in page.enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let _ = write!(out, "{}:{}:{}", label.as_str(), h.line, h.text);
    }
}

fn write_bare_content(out: &mut String, page: &[(Label, Hit)], single: bool) {
    if single {
        for (i, (_, h)) in page.iter().enumerate() {
            if i > 0 {
                out.push('\n');
            }
            let _ = write!(out, "{}\t{}", h.line, h.text);
        }
        return;
    }
    let mut i = 0;
    while i < page.len() {
        let label = page[i].0.as_str();
        let start = i;
        i += 1;
        while i < page.len() && page[i].0.as_str() == label {
            i += 1;
        }
        let count = i - start;
        if start > 0 {
            out.push('\n');
        }
        if count == 1 {
            out.push_str(label);
        } else {
            let _ = write!(out, "{label} ({count} hits)");
        }
        for (_, h) in &page[start..i] {
            let _ = write!(out, "\n{}\t{}", h.line, h.text);
        }
    }
}

#[cfg(test)]
mod count_rows {
    use super::*;

    /// A file whose lines count 0 in all (multi-line matches whose recount found nothing) has no row, as grep-printer's
    /// summary printer leaves it out (`exclude_zero(true)`); the summary counts the rows shown.
    #[test]
    fn a_file_counting_zero_has_no_row() {
        let path = Arc::new(AbsPath::new(if cfg!(windows) { "C:\\a" } else { "/a" }).expect("an absolute path"));
        let hit = |count| Hit { path: Arc::clone(&path), line: 1, text: String::new(), count };
        let all = vec![(Label::from("./a.ts"), hit(2)), (Label::from("./b.ts"), hit(0))];
        let window = Window { limit: usize::MAX, offset: 0, context: None, case_insensitive: false, clamped_from: None };
        assert_eq!(count_body(&all, &window, true), "./a.ts:2\n[total 2 matches across 1 file]");
    }

    #[test]
    fn count_rows_keep_distinct_files_with_the_same_display_label() {
        let root = AbsPath::new(if cfg!(windows) { "C:\\a" } else { "/a" }).expect("an absolute path");
        let row = |file, count| (Label::from("./same.ts"), Hit { path: Arc::new(root.join(file)), line: 0, text: String::new(), count });
        let mut all = vec![row("b.ts", 3), row("a.ts", 2), row("a.ts", 2)];
        sort_hits(&mut all, Mode::Count);
        let window = Window { limit: usize::MAX, offset: 0, context: None, case_insensitive: false, clamped_from: None };
        assert_eq!(count_body(&all, &window, true), "./same.ts:2\n./same.ts:3\n[total 5 matches across 2 files]");
    }

    /// Incremental byte-length calculation must match the actual rendered byte length at every prefix
    /// across single, grouped (including 1->2, 9->10, 99->100 hit counts), fanout, files, and count modes.
    #[test]
    fn non_adaptive_length_matches_rendered_bytes_exactly() {
        let root = AbsPath::new(if cfg!(windows) { "C:\\ws" } else { "/ws" }).expect("an absolute path");
        let mut hits = Vec::new();
        let p_a = Arc::new(root.join("a.rs"));
        let p_b = Arc::new(root.join("b.rs"));
        let p_c = Arc::new(root.join("c.rs"));
        for line in 1..=105u64 {
            hits.push((Label::from("./a.rs"), Hit { path: Arc::clone(&p_a), line, text: format!("match {line}"), count: 1 }));
        }
        hits.push((Label::from("./b.rs"), Hit { path: Arc::clone(&p_b), line: 7, text: "solo".to_owned(), count: 1 }));
        for line in 1..=12u64 {
            hits.push((Label::from("./c.rs"), Hit { path: Arc::clone(&p_c), line, text: format!("tail {line}"), count: 1 }));
        }
        for (single, fanout) in [(true, false), (false, false), (false, true)] {
            let shape = Shape { mode: Mode::Content, single, fanout, complete: true, totals: Totals::Streamed };
            let mut state = BareLenState::new(shape);
            for k in 1..=hits.len() {
                let measured = state.push(hits[k - 1].0.as_str(), &hits[k - 1].1);
                let mut rendered = String::new();
                if fanout {
                    write_bare_fanout(&mut rendered, hits[..k].iter());
                } else {
                    write_bare_content(&mut rendered, &hits[..k], single);
                }
                assert_eq!(measured, rendered.len(), "mismatch at k={k} single={single} fanout={fanout}");
            }
        }
        // Verify PageRender::measure_non_adaptive matches exact rendered byte length across bare/files/count.
        for complete in [true, false] {
            let window = Window { limit: usize::MAX, offset: 0, context: BARE, case_insensitive: false, clamped_from: None };
            let shape = Shape { mode: Mode::Content, single: false, fanout: false, complete, totals: Totals::Streamed };
            let pr = PageRender {
                all: &hits,
                after_hits: &hits,
                available: hits.len(),
                had_any_hits: true,
                errors: &[],
                shape,
                pattern: "match",
                budget: 512,
                partial: if complete { "" } else { TIMEOUT_WARNING },
                binary_matched: &[],
                binary_note: "",
                files: None,
                counts: None,
            };
            let full = pr.compose_non_adaptive(window, 0);
            let tail_len = pr.tail_len();
            let (fits, len, _) = pr.measure_non_adaptive(window, hits.len(), full.len(), tail_len, 0);
            assert!(fits && len == full.len(), "complete={complete}: fits={fits} len={len} full={}", full.len());
            let (fits_under, _, best) = pr.measure_non_adaptive(window, hits.len(), full.len() - 1, tail_len, 0);
            assert!(!fits_under);
            let (delivered, exact_len) = best.expect("a prefix must fit");
            let cut = pr.compose_non_adaptive(Window { limit: delivered, ..window }, exact_len);
            assert_eq!(cut.len(), exact_len);
            assert!(cut.len() <= full.len() - 1);
            let next = pr.compose_non_adaptive(Window { limit: delivered + 1, ..window }, 0);
            assert!(next.len() > full.len() - 1);
        }
    }

    /// Streaming 20,000 bare hits into `BareRetainer` and fitting via `PageRender::fit_non_adaptive`
    /// allocates strictly in proportion to the delivered page, not the 20,000 total hits.
    #[test]
    fn bare_retainer_and_fit_allocate_in_proportion_to_delivered_page() {
        let path = Arc::new(AbsPath::new(if cfg!(windows) { "C:\\ws\\big.txt" } else { "/ws/big.txt" }).expect("an absolute path"));
        let label = Label::from("big.txt");
        let cap = grep_max_bytes();
        let rows: Vec<(u64, String)> = (1..=20_000u64).map(|line| (line, format!("needle {line:05} {}", "x".repeat(80)))).collect();

        let before = crate::fs::grep_context::thread_alloc_count();
        let mut retainer = BareRetainer::new(BareFit { offset: 0, limit: usize::MAX, cap, keep: cap, fanout: false });
        for (line, text) in rows {
            retainer.push_match(Arc::clone(&path), label.clone(), line, text);
        }
        let retained = retainer.finish();
        let available = retained.hits.len() + usize::from(retained.meta.has_more);
        let shape = Shape { mode: Mode::Content, single: true, fanout: false, complete: true, totals: Totals::Streamed };
        let pr = PageRender {
            all: &retained.hits,
            after_hits: &retained.hits,
            available,
            had_any_hits: true,
            errors: &[],
            shape,
            pattern: "needle",
            budget: cap,
            partial: "",
            binary_matched: &[],
            binary_note: "",
            files: None,
            counts: None,
        };
        let window = Window { limit: usize::MAX, offset: 0, context: BARE, case_insensitive: false, clamped_from: None };
        let paged = pr.fit_non_adaptive(window, Some(cap));
        let allocs = crate::fs::grep_context::thread_alloc_count() - before;

        assert!(paged.by_cap && !paged.oversize);
        assert!(paged.text.len() <= cap, "len={} > cap={cap}", paged.text.len());
        assert!(paged.delivered >= 400 && paged.delivered <= 600, "delivered={}", paged.delivered);
        assert_eq!(paged.next, Some(paged.delivered));
        assert!(allocs < 2_500, "20,000 bare hits allocated {allocs} times (expected bounded by delivered page)");
    }

    /// Adaptive prefix paging delivers all 17 adjacent matches without a paging notice when 16 matches
    /// plus a paging notice would exceed `cap` while all 17 fit without one.
    #[tokio::test]
    async fn adaptive_page_delivers_full_window_when_paging_notice_would_exceed_cap() {
        let root = AbsPath::new(if cfg!(windows) { "C:\\ws" } else { "/ws" }).expect("an absolute path");
        let path = Arc::new(root.join("a.txt"));
        let long_row = format!("needle {}", "x".repeat(30));
        let short_row = "needle".to_owned();
        let mut content = String::new();
        let mut all = Vec::with_capacity(17);
        for line in 1..=17u64 {
            let text = if line == 17 { short_row.clone() } else { long_row.clone() };
            content.push_str(&text);
            content.push('\n');
            all.push((Label::from("./a.txt"), Hit { path: Arc::clone(&path), line, text, count: 1 }));
        }
        let ctx = crate::fs::tests::context_seeded(
            &root,
            Arc::new(mixdog_core_api::domain::mock::MockFileService::default()),
            vec![("a.txt".to_owned(), content.into_bytes())],
        )
        .await;
        let collected = Collected {
            all,
            retained: None,
            complete: true,
            timed_out: false,
            scan_errors: 0,
            binary_skipped: 0,
            binary_matched: Vec::new(),
            errors: Vec::new(),
            single: false,
            all_bad: false,
        };
        let window = Window { limit: usize::MAX, offset: 0, context: None, case_insensitive: false, clamped_from: None };
        let cap = 681usize;
        let mut sources = SourceCache::default();
        let paged = GrepTool::page((&ctx, &mut sources), &collected, window, "needle", (Mode::Content, false, Cut::Section), cap, Some(cap), Totals::Streamed)
            .await
            .expect("adaptive page");
        assert_eq!(paged.delivered, 17);
        assert_eq!(paged.next, None);
        assert!(!paged.by_cap);
        assert_eq!(paged.text.len(), cap);
        assert!(paged.text.contains("17\tneedle"), "{}", paged.text);
        assert!(!paged.text.contains("offset:"), "{}", paged.text);
    }
}

/// Waits until a search's hard deadline: a sleep on the runtime's clock, or a test's timer.
pub type SearchTimer = Arc<dyn Fn(std::time::Instant) -> std::pin::Pin<Box<dyn Future<Output = ()> + Send>> + Send + Sync>;
pub struct GrepTool {
    spec: ToolSpec,
    timer: SearchTimer,
    state: Option<Arc<super::super::read_state::ReadState>>,
}
impl GrepTool {
    pub fn new() -> Self {
        Self::with_timer(Arc::new(|at| Box::pin(mixdog_rt::time::sleep_until(at.into()))))
    }

    /// A grep whose searches' hard deadlines pass on `timer`.
    pub fn with_timer(timer: SearchTimer) -> Self {
        Self { spec: spec_from_def(GREP_SPEC, true, &[]), timer, state: None }
    }

    /// The read state shared with `read` and `edit`: the rows an answer shows are rows `edit` takes line numbers from.
    #[must_use]
    pub fn with_state(mut self, state: Arc<super::super::read_state::ReadState>) -> Self {
        self.state = Some(state);
        self
    }

    /// Notes the numbered rows `text`, the answer to a call of model response `response`, shows of each file.
    async fn note_rows(&self, ctx: &ToolContext, args: &JsonValue, text: &str, response: u64) {
        let Some(views) = self.state.as_deref().map(super::super::read_state::ReadState::views).filter(|views| views.enabled()) else { return };
        let scopes = arg_strings(args, "path");
        let only = if let [one] = scopes.as_slice() { Some(one.as_str()) } else { None };
        // A listing row `path:line:text` whose text holds `:digits:` reads as a row of a longer path too: where a file
        // of that longer name exists, the row names no file for sure.
        let mut others = std::collections::HashSet::new();
        for (asked, longer) in text.split('\n').flat_map(longer_paths).collect::<std::collections::BTreeSet<_>>().into_iter().enumerate() {
            let exists = match resolve_path(&ctx.cwd, longer) {
                Ok(abs) if asked < LONGER_PATHS_ASKED => ctx.files.stat(ctx.io.interactive, abs).await.is_ok(),
                Ok(_) => true,
                Err(_) => false,
            };
            if exists {
                others.insert(longer);
            }
        }
        for (label, rows) in shown_rows(text, only, &others) {
            views.note_search_rows(ctx, &label, rows, response).await;
        }
    }
}

/// The longer paths of one answer whose existence is asked of the file service; past them a longer path counts as there.
const LONGER_PATHS_ASKED: usize = 64;

/// Where a `:digits:` starts in `line`, each one after the first: the paths a listing row `path:line:text` could also
/// be a row of, were a file named so.
fn longer_paths(line: &str) -> impl Iterator<Item = &str> {
    let bytes = line.as_bytes();
    (1..bytes.len())
        .filter(move |&at| {
            if bytes[at] != b':' {
                return false;
            }
            let digits = bytes[at + 1..].iter().take_while(|b| b.is_ascii_digit()).count();
            digits > 0 && bytes.get(at + 1 + digits) == Some(&b':')
        })
        .skip(1)
        .map(move |at| &line[..at])
}

/// The numbered rows a grep answer shows, per file as the answer names it: the rows under a context block's
/// `# path:line [lines a-b]` or a grouped page's `# path [a/b hits…]`, the rows under a bare group's path line or a one-file section's `# grep path` (`only`, the
/// call's one scope, for an answer over one file, which names none), and each `path:line:text` row of a listing that
/// could be a row of no file in `others`.
fn shown_rows(text: &str, only: Option<&str>, others: &std::collections::HashSet<&str>) -> Vec<(String, Vec<(u64, String)>)> {
    static BLOCK: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^# (.+):\d+ \[lines \d+-\d+\]$").expect("block header"));
    static COMPACT: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^(.+?):(\d+):(.*?)(?: \[lines \d+-\d+\])?$").expect("compact row"));
    static HITS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"^(.+) \((\d+) hits\)$").expect("hit count"));
    static GROUPED: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^# (.+) \[(?:\d+/)?\d+\+? hits(?:, rest offset:\d+)?\]$").expect("grouped file"));
    let numbered = |line: &str| {
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        digits > 0 && line[digits..].starts_with('\t')
    };
    let mut out: Vec<(String, Vec<(u64, String)>)> = Vec::new();
    let mut label = only.map(str::to_owned);
    let mut push = |label: &str, n: u64, row: &str| match out.last_mut() {
        Some((last, rows)) if last == label => rows.push((n, row.to_owned())),
        _ => out.push((label.to_owned(), vec![(n, row.to_owned())])),
    };
    let lines: Vec<&str> = text.split('\n').collect();
    for (at, line) in lines.iter().copied().enumerate() {
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0
            && let Some(row) = line[digits..].strip_prefix('\t')
        {
            if let (Some(label), Ok(n)) = (&label, line[..digits].parse()) {
                push(label, n, row);
            }
        } else if let Some(block) = BLOCK.captures(line).or_else(|| GROUPED.captures(line)) {
            label = Some(block[1].to_owned());
        } else if let Some(section) = line.strip_prefix("# grep ") {
            // A section of one path names the file its bare rows are of; a pattern's section names none.
            label = if section.starts_with("pattern:") || section == "(unattributed matches)" { only.map(str::to_owned) } else { Some(section.to_owned()) };
        } else if let Some(row) = COMPACT.captures(line).filter(|_| !lines.get(at + 1).is_some_and(|next| numbered(next))) {
            // A line with numbered rows under it is a group's path line, whatever its own name looks like.
            if let Ok(n) = row[2].parse()
                && !longer_paths(line).any(|longer| others.contains(longer))
            {
                push(&row[1], n, &row[3]);
            }
        } else if !line.is_empty() && !line.starts_with(['#', '[']) {
            // A group's path line carries its hit count when it has two or more rows, and a file's own name may end like
            // one: the count is a count only when the rows under the line number that many.
            let rows = lines[at + 1..].iter().take_while(|row| numbered(row)).count();
            label = match HITS.captures(line) {
                Some(counted) if rows != 1 => (counted[2].parse() == Ok(rows)).then(|| counted[1].to_owned()),
                _ => Some(line.to_owned()),
            };
        }
    }
    out
}

#[cfg(test)]
mod shown_row_labels {
    use std::collections::HashSet;

    use super::shown_rows;

    /// A file whose own name ends like a hit count is named whole by its one-row group, and a group's count is taken off
    /// only when it counts the rows under it: no row is credited to a sibling file the answer never showed.
    #[test]
    fn a_group_line_is_the_file_it_names_and_not_a_sibling_whose_name_it_ends_with() {
        let rows = |n: u64| (n, "x".to_owned());
        let shown = |text: &str| shown_rows(text, None, &HashSet::new());
        assert_eq!(shown("a.txt (2 hits)\n3\tx"), [("a.txt (2 hits)".to_owned(), vec![rows(3)])]);
        assert_eq!(shown("a.txt (2 hits)\n3\tx\n9\tx"), [("a.txt".to_owned(), vec![rows(3), rows(9)])]);
        assert_eq!(shown("a.txt (2 hits) (2 hits)\n3\tx\n9\tx"), [("a.txt (2 hits)".to_owned(), vec![rows(3), rows(9)])]);
        assert_eq!(shown("a.txt (1 hits)\n3\tx"), [("a.txt (1 hits)".to_owned(), vec![rows(3)])]);
        assert_eq!(shown("a.txt (3 hits)\n3\tx\n9\tx"), []);
        assert_eq!(shown("a.txt\n3\tx\nb.txt (2 hits)\n1\tx\n2\tx"), [("a.txt".to_owned(), vec![rows(3)]), ("b.txt".to_owned(), vec![rows(1), rows(2)])]);
        assert_eq!(
            shown("# a.txt:3 [lines 3-3]\n3\tx\n# :9 [lines 9-9]\n9\tx\n# b.txt:2 [lines 2-2]\n2\tx"),
            [("a.txt".to_owned(), vec![rows(3), rows(9)]), ("b.txt".to_owned(), vec![rows(2)])]
        );
    }

    /// A grouped page's rows are those of the file its line names; a line it only names is a row of none.
    #[test]
    fn a_grouped_pages_rows_are_those_of_the_file_named_above_them() {
        let text = "[9+ matches in 3+ files, too long]\n# grep x.rs [2/7 hits, rest offset:2]\n3\tx\n[line 4 is too long to show; read it]\n# b.rs [1 hits]\n8\tx\n# c.rs [0/1+ hits]\n[more matches: same grep call + {\"offset\":9}]";
        assert_eq!(
            shown_rows(text, None, &HashSet::new()),
            [("grep x.rs".to_owned(), vec![(3, "x".to_owned())]), ("b.rs".to_owned(), vec![(8, "x".to_owned())])]
        );
    }

    /// A listing row whose text holds `:digits:` is a row of the shorter path only while no file bears the longer name.
    #[test]
    fn a_listing_row_that_a_longer_named_file_could_own_is_a_row_of_no_file() {
        let row = "a.txt:3:x:7:y";
        assert_eq!(shown_rows(row, None, &HashSet::new()), [("a.txt".to_owned(), vec![(3, "x:7:y".to_owned())])]);
        assert_eq!(shown_rows(row, None, &HashSet::from(["a.txt:3:x"])), []);
        assert_eq!(shown_rows("a.txt:3:plain", None, &HashSet::from(["a.txt:3:x"])), [("a.txt".to_owned(), vec![(3, "plain".to_owned())])]);
    }

    /// A group's path line that reads like a listing row is the file's name: its rows are that file's and none of
    /// the shorter-named one's.
    #[test]
    fn a_group_line_that_reads_like_a_listing_row_names_its_own_file() {
        let none = HashSet::new();
        assert_eq!(shown_rows("a.txt:3:x\n9\tm", None, &none), [("a.txt:3:x".to_owned(), vec![(9, "m".to_owned())])]);
        assert_eq!(shown_rows("a.txt:3:x (2 hits)\n9\tm\n12\tm", None, &none), [("a.txt:3:x".to_owned(), vec![(9, "m".to_owned()), (12, "m".to_owned())])]);
    }
}

impl Default for GrepTool {
    fn default() -> Self {
        Self::new()
    }
}
impl GrepTool {
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    #[allow(clippy::too_many_arguments)]
    async fn run_one_root(
        &self,
        ctx: &ToolContext,
        (raw, args, pattern, globs): (&str, &JsonValue, &str, &[String]),
        (mode, bound, class): (Mode, Option<usize>, SearchClass),
        bare_fit: Option<BareFit>,
        shared_budget: Option<(&AtomicUsize, usize)>,
        budget_ms: u64,
    ) -> Result<Scanned, ToolError> {
        let abs = match super::super::read::guarded_target(ctx, raw).await? {
            Ok(abs) => abs,
            Err(refusal) => return Ok(Scanned::error(refusal)),
        };
        let stat = match guarded(ctx, "grep", ctx.files.stat(ctx.io.interactive, abs.clone())).await? {
            Ok(s) => s,
            Err(e) if super::super::not_found::missing_code(&e.kind).is_some() => {
                let code = super::super::not_found::missing_code(&e.kind).unwrap_or("ENOENT");
                return Ok(Scanned::error(super::super::not_found::grep_missing(ctx, &abs, raw, code).await));
            }
            Err(e) => return Err(fs_failure(&e, raw)),
        };
        let single_file = stat.kind == EntryKind::File;
        let prefix = grep_display_root(raw, &abs, &ctx.cwd);
        let (request, deadlines) = scan_request(&abs, single_file, (args, pattern, globs), (mode, bound, class), budget_ms, ctx);
        let mut stream = if mode == Mode::Content || (mode == Mode::Files && bound.is_some()) {
            ctx.files.search_text(ctx.io.maintenance, request.clone())
        } else {
            ctx.files.search_summary(ctx.io.maintenance, request.clone())
        };
        let mut scanned = self
            .drain_scan(ctx, &mut *stream, (&abs, &prefix, single_file), (mode, bound, bare_fit, shared_budget), (pattern, request.multiline), deadlines)
            .await?;
        if single_file && !arg_bool(args, "text") && scanned.binary_skipped > 0 {
            let probe_req = SearchRequest { binary_as_text: true, first_per_file: true, limit: None, ..request };
            let mut probe_stream = ctx.files.search_summary(ctx.io.maintenance, probe_req);
            if let Ok(probe) = self
                .drain_scan(
                    ctx,
                    &mut *probe_stream,
                    (&abs, &prefix, true),
                    (Mode::Files, Some(1), None, None),
                    (pattern, request.multiline),
                    SearchDeadlines::within(ctx, budget_ms),
                )
                .await
                && probe.hits.iter().any(|(_, h)| h.count > 0)
            {
                scanned.binary_matched = Some(display_path(abs.as_path(), &ctx.cwd));
                scanned.binary_skipped = scanned.binary_skipped.saturating_sub(1);
            }
        }
        Ok(scanned)
    }
}

enum CombinedPatterns {
    Answered((Vec<String>, Vec<String>, Option<String>)),
    Overflow,
    Declined { skip_prefilter: bool },
}

/// The scan of one root as a server request, and the deadlines it runs under.
fn scan_request(
    abs: &AbsPath,
    single_file: bool,
    (args, pattern, globs): (&JsonValue, &str, &[String]),
    (mode, bound, class): (Mode, Option<usize>, SearchClass),
    budget_ms: u64,
    ctx: &ToolContext,
) -> (SearchRequest, SearchDeadlines) {
    let include_noise = arg_bool(args, "include_noise");
    let (root, mut include_globs) = if single_file {
        let parent = AbsPath::new(abs.as_path().parent().unwrap_or(abs.as_path()).to_path_buf()).unwrap_or_else(|| abs.clone());
        // Anchored to the parent: a bare name would match that name in every folder below it.
        let name = abs.as_path().file_name().map(|n| format!("/{}", escape_glob(&n.to_string_lossy())));
        (parent, name.into_iter().collect::<Vec<_>>())
    } else {
        (abs.clone(), Vec::new())
    };
    let mut exclude_globs = Vec::new();
    if single_file {
        // The file is its parent's own entry: no folder beside it is entered to find it.
        exclude_globs.push("/*/".to_owned());
    }
    // grep-request.mjs `resolveGrepScope`: a caller's glob with each Windows `\` a `/` (`canonicalizeGlobSlashes`).
    for g in globs.iter().map(|g| canonical_glob_slashes(g)) {
        match g.strip_prefix('!') {
            Some(neg) => exclude_globs.push(neg.to_owned()),
            // A file operand is its one candidate: an include glob, which only ever added files beside the name it
            // matched, neither widens nor narrows it (the file is searched whether the glob matches it or not).
            None if single_file => {}
            None => include_globs.push(g),
        }
    }
    if !include_noise {
        for n in NOISE_DIRS {
            // A noise directory the caller explicitly searches inside stays visible.
            let inside = abs.as_path().components().any(|c| c.as_os_str() == *n);
            if !inside {
                exclude_globs.push(format!("**/{n}/**"));
            }
        }
    }
    let deadlines = SearchDeadlines::within(ctx, budget_ms);
    let request = SearchRequest {
        root,
        pattern: pattern.to_owned(),
        regex: true,
        // `-i` (`caseInsensitive` of grep-request.mjs, ripgrep's `-i`).
        case_sensitive: args.get("-i") != Some(&JsonValue::Bool(true)),
        include_globs,
        exclude_globs,
        include_hidden: true,
        // A file named as the path is searched whatever the ignore rules say, as ripgrep does a file operand.
        respect_ignore: !include_noise && !single_file,
        // Explicit opt-in multiline (`-U --multiline-dotall`), PCRE2 (`-P`), and `text` (`--text`).
        multiline: multiline_mode(args),
        pcre2: UNSUPPORTED_REGEX.is_match(pattern),
        binary_as_text: arg_bool(args, "text"),
        // The scan itself ends at the window (an unbounded file list or counts read every match), as Node's server's
        // `collect_until` does; an unlimited content listing stops at the 200,000-match cap. Bounded Files probes (such
        // as `no_candidate_files` with `Some(1)`) pass their bound so the scan stops at the first matching file.
        limit: match mode {
            Mode::Content => Some(bound.map_or(CONTENT_MATCH_CAP, |n| n.max(1))),
            Mode::Files => bound.map(|n| n.max(1)),
            Mode::Count => None,
        },
        // A file list reads each file to its first match (`--files-with-matches`).
        first_per_file: mode == Mode::Files,
        only_matching: mode == Mode::Content && arg_bool(args, "-o"),
        deadline: Some(deadlines.soft.into_std()),
        class,
    };
    (request, deadlines)
}

type ScanLimits<'a> = (Mode, Option<usize>, Option<BareFit>, Option<(&'a AtomicUsize, usize)>);

impl GrepTool {
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    #[allow(clippy::too_many_arguments)]
    async fn drain_scan(
        &self,
        ctx: &ToolContext,
        stream: &mut dyn mixdog_core_api::domain::common::EventSource<Result<SearchMatch, FsError>>,
        (abs, prefix, single_file): (&AbsPath, &str, bool),
        (mode, bound, bare_fit, shared_budget): ScanLimits<'_>,
        (pattern, multiline): (&str, bool),
        deadlines: SearchDeadlines,
    ) -> Result<Scanned, ToolError> {
        let mut hits: Vec<(Label, Hit)> = Vec::new();
        let mut retainer = if mode == Mode::Content { bare_fit.map(BareRetainer::new) } else { None };
        let mut summaries = std::collections::HashMap::<AbsPath, u64>::new();
        let mut binary_skipped = std::collections::HashSet::<AbsPath>::new();
        let mut errors = 0usize;
        let mut bad_pattern = None;
        let mut timed_out = false;
        let mut refused = None;
        let mut budget_exceeded = false;
        let mut last_file: Option<(Arc<AbsPath>, Label)> = None;
        let mut intern_file = |path: AbsPath| -> (Arc<AbsPath>, Label) {
            if let Some((prev_path, prev_label)) = &last_file
                && prev_path.as_ref() == &path
            {
                return (Arc::clone(prev_path), prev_label.clone());
            }
            let label = if single_file {
                Label::from(display_path(path.as_path(), &ctx.cwd))
            } else {
                Label::from(format!("{prefix}/{}", display_under(path.as_path(), abs.as_path())))
            };
            let path = Arc::new(path);
            last_file = Some((Arc::clone(&path), label.clone()));
            (path, label)
        };
        // The stream is read to its end, past the bound: the scan stops itself at its limit, and the deadline it may
        // report after its last match belongs to the answer (Node's server checks it once more after its scan).
        let end = pull_until(ctx, stream, (self.timer)(deadlines.hard.into_std()), |item| {
            match item {
                Ok(SearchMatch { path, line: 0, column: 0, count: 0, .. }) => {
                    binary_skipped.insert(path);
                }
                Ok(SearchMatch { path, line, text, count, .. }) => {
                    if mode == Mode::Content {
                        if let Some(retainer) = &mut retainer {
                            let seen = retainer.total_seen();
                            if seen >= CONTENT_MATCH_CAP {
                                return false;
                            }
                            if !bound.is_some_and(|n| seen >= n.max(1)) {
                                let (path, label) = intern_file(path);
                                retainer.push_match(path, label, line, text);
                            }
                        } else {
                            if hits.len() >= CONTENT_MATCH_CAP {
                                return false;
                            }
                            if !bound.is_some_and(|n| hits.len() >= n.max(1)) {
                                if let Some((shared, max_total)) = shared_budget
                                    && shared.fetch_add(1, AtomicOrdering::Relaxed) >= max_total
                                {
                                    budget_exceeded = true;
                                    return false;
                                }
                                let (path, label) = intern_file(path);
                                hits.push((label, Hit { path, line, text, count }));
                            }
                        }
                    } else if mode == Mode::Count {
                        *summaries.entry(path).or_default() += count;
                    } else if !bound.is_some_and(|n| summaries.len() >= n.max(1)) {
                        let inserted = !summaries.contains_key(&path);
                        if inserted
                            && let Some((shared, max_total)) = shared_budget
                            && shared.fetch_add(1, AtomicOrdering::Relaxed) >= max_total
                        {
                            budget_exceeded = true;
                            return false;
                        }
                        summaries.entry(path).or_insert(count);
                    }
                }
                Err(FsError { kind: FsErrorKind::TimedOut, path, .. }) => {
                    timed_out = true;
                    // A file the deadline cut is not answered in part.
                    if let Some(cut) = path {
                        if let Some(retainer) = &mut retainer {
                            retainer.remove_path(&cut);
                        } else {
                            hits.retain(|(_, h)| h.path.as_ref() != &cut);
                        }
                        summaries.remove(&cut);
                        binary_skipped.remove(&cut);
                    }
                }
                Err(e) => match e.kind {
                    FsErrorKind::InvalidPattern { message } => bad_pattern = Some(message),
                    ref kind @ (FsErrorKind::Saturated | FsErrorKind::CancelStalled { .. }) => refused = refusal_reason(kind),
                    _ => {
                        errors += 1;
                        // A file whose search failed is not answered in part (Node's server drops its printed lines).
                        if let Some(failed) = e.path {
                            if let Some(retainer) = &mut retainer {
                                retainer.remove_path(&failed);
                            } else {
                                hits.retain(|(_, h)| h.path.as_ref() != &failed);
                            }
                            summaries.remove(&failed);
                            binary_skipped.remove(&failed);
                        }
                    }
                },
            }
            true
        })
        .await;
        let complete = match end {
            PullEnd::Cancelled => return Err(cancelled()),
            PullEnd::Deadline => false,
            // A file the scan could not read leaves the answer incomplete (serve_search/search.rs `response_window`).
            PullEnd::Exhausted => !timed_out && errors == 0,
            // The search's hard deadline: the server never answered (`requestNative`'s timer, `timeoutError`); the search
            // was stopped as Node's client cancels and then ends its server.
            PullEnd::Timer => {
                let text = format!("Error: native content search exceeded its {}ms total deadline.", deadlines.hard_ms);
                return Err(fail(ToolErrorCode::Failed { reason: text.clone() }, text));
            }
        };
        if let Some(reason) = refused {
            return Err(refusal(reason));
        }
        // Clean parser text without doubled "regex parse error:" prefix or grep-regex's internal `(?:…)` wrapper.
        if let Some(message) = bad_pattern {
            let (clean, needs_multiline) = if UNSUPPORTED_REGEX.is_match(pattern) {
                (message, false)
            } else {
                match regex::Regex::new(pattern).err() {
                    Some(err) => (err.to_string(), false),
                    None => {
                        let needs = !multiline && (has_regex_newline(pattern) || message.contains("'\\n'") || message.contains("line terminator"));
                        (message, needs)
                    }
                }
            };
            let hint = if needs_multiline { "; set multiline:true to match across lines" } else { "" };
            let error =
                if clean.starts_with("regex parse error") { format!("Error: {clean}{hint}") } else { format!("Error: regex parse error: {clean}{hint}") };
            return Ok(Scanned { single_file, bad_pattern: true, ..Scanned::error(error) });
        }
        let retained = if let Some(retainer) = retainer {
            let out = retainer.finish();
            hits = out.hits;
            Some(out.meta)
        } else {
            if mode != Mode::Content {
                // Summaries have no line number; counts are identified by path rather than this sentinel.
                hits = summaries
                    .into_iter()
                    .map(|(path, count)| {
                        let (path, label) = intern_file(path);
                        (label, Hit { path, line: 0, text: String::new(), count })
                    })
                    .collect();
            }
            None
        };
        Ok(Scanned {
            hits,
            retained,
            budget_exceeded,
            complete,
            timed_out,
            scan_errors: errors,
            binary_skipped: binary_skipped.len(),
            binary_matched: None,
            error: String::new(),
            single_file,
            bad_pattern: false,
        })
    }
}
#[async_trait]
impl Tool for GrepTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let output = with_broad_times(self.respond(ctx, args.clone())).await?;
        // An answer past the inline limit reaches the model as a preview, which shows none of its rows for sure; a list
        // of files or of counts shows no row of any file.
        if let (Some(response), Some(ToolPart::Text(text))) = (ctx.options.response, output.parts.first())
            && !past_inline(text)
            && let Ok(args) = promote_output_mode(promote_legacy_args(args, true))
            && mode_of(&args) == Mode::Content
            && !arg_bool(&args, "-o")
        {
            self.note_rows(ctx, &args, text, response).await;
        }
        Ok(output)
    }
}
enum PreCollected {
    CombinedPaths(String, Vec<(Vec<(Label, Hit)>, bool)>),
    Sections(Vec<Result<Collected, ToolError>>),
    Rescan,
}

enum AnswerOutcome {
    Fit(String),
    Overflow(PreCollected),
}

impl GrepTool {
    /// The answer within Node's context budget (`GREP_OUTPUT_MAX_BYTES` characters), then capped as
    /// executeBuiltinTool caps it (builtin.mjs `_budgetBuiltinOutput`: `capLineOrientedToolOutput` at
    /// `GREP_OUTPUT_MAX_BYTES` bytes with `_grepBudgetFooter`).
    async fn respond(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let mut args = promote_output_mode(promote_legacy_args(args, true))?;
        let mode = mode_of(&args);
        let is_context = mode == Mode::Content && Window::of(&args, mode).context != BARE;
        let cap = if is_context { super::super::grep_context::context_max_bytes() } else { grep_max_bytes() };
        let mut complete = true;
        let mut sources = SourceCache::default();
        let output = |text, complete| {
            let mut output = text_output(text);
            output.meta = Some(serde_json::json!({ "complete": complete }));
            output
        };
        // Every scope is admitted before the first stat of any of the scans below (fan-out, prefilter, combined pass).
        // The scopes are normalised first, as the call does; one the arg guard refuses is answered by that guard.
        let mut scoped = args.clone();
        if guard_scope_args(&mut scoped).is_ok() {
            args = scoped;
            let mut scopes = arg_strings(&args, "path");
            if scopes.is_empty() {
                scopes.push(".".to_owned());
            }
            for raw in &scopes {
                if let Err(refusal) = super::super::read::guarded_target(ctx, raw).await? {
                    return Ok(output(refusal, true));
                }
            }
        }
        // A resumed fan-out (`section`) goes straight to the sections it names. A call with one section is its own section 0.
        if let Some(section) = args.get("section").cloned() {
            if let Some(text) = self.fanout_paged((ctx, &mut sources), &args, cap, None, Cut::Section, &mut complete).await? {
                return Ok(output(text, complete));
            }
            if section.as_u64() != Some(0) {
                return Err(invalid(
                    "section",
                    "range",
                    "Error: grep arg \"section\" continues a call over several paths or patterns; this call has one section.",
                ));
            }
            if let Some(object) = args.as_object_mut() {
                object.shift_remove("section");
            }
        }
        // The call's cap is shared evenly by its sections.
        let cap = (cap / section_count(&args)).max(512);
        let text = match self.answer((ctx, &mut sources), args.clone(), cap, Some(cap), &mut complete).await? {
            // One section is fitted to the cap where it is rendered. A call of several sections has the cap for each of them:
            // with one past it, or a result too large for the cap named in place of being shown, or context blocks dropped to
            // fit (each section stops where its own budget ends, so no one offset continues them all), each section is
            // re-delivered as whole results with its own (section, offset) cursor ([`Self::fanout_paged`]).
            AnswerOutcome::Fit(text) if section_over(&text, cap) || text.contains(OVERSIZE_MARK) || (is_context && text.contains(PAGED_MARK)) => {
                self.fanout_paged((ctx, &mut sources), &args, cap, None, Cut::Section, &mut complete).await?.unwrap_or(text)
            }
            AnswerOutcome::Fit(text) => text,
            AnswerOutcome::Overflow(pre) => {
                self.fanout_paged((ctx, &mut sources), &args, cap, Some(pre), Cut::Section, &mut complete).await?.unwrap_or_default()
            }
        };
        let text = self.grouped_if_long((ctx, &mut sources), &args, text, &mut complete).await?;
        Ok(output(text, complete))
    }

    /// `text`, the answer to a call of several sections, or each of them cut to its share of a grouped page when the
    /// whole would not reach the model inline. A call of one section was grouped where it was rendered
    /// ([`Self::search_paged`]).
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn grouped_if_long(&self, io: GrepIo<'_>, args: &JsonValue, text: String, complete: &mut bool) -> Result<String, ToolError> {
        if !past_inline(&text) {
            return Ok(text);
        }
        match self.fanout_paged(io, args, GROUPED_MAX_BYTES, None, Cut::Grouped(None), complete).await {
            Ok(grouped) => Ok(grouped.unwrap_or(text)),
            Err(e) if matches!(e.code, ToolErrorCode::Cancelled) => Err(e),
            Err(_) => Ok(text),
        }
    }
}

/// Parses a path argument passed as a JSON array serialized inside a string (e.g. `["a.txt", "b.txt"]`).
/// Returns `Ok(Some(items))` for a valid JSON array, `Err(msg)` for a malformed JSON string array, and `Ok(None)`
/// for plain paths (including bracketed directory names such as `[id]`).
fn parse_string_array_path(raw: &str) -> Result<Option<Vec<JsonValue>>, String> {
    let trimmed = mixdog_js::js_trim(raw);
    if !(trimmed.starts_with('[') && trimmed.ends_with(']')) {
        return Ok(None);
    }
    match serde_json::from_str::<JsonValue>(trimmed) {
        Ok(JsonValue::Array(items)) => Ok(Some(items)),
        Ok(_) => Ok(None),
        Err(err) => {
            let inner = mixdog_js::js_trim(&trimmed[1..trimmed.len() - 1]);
            if inner.starts_with('"') {
                return Err(err.to_string());
            }
            // A list written without quotes (`[a/x.rs, b/y.rs]`): its commas separate the paths, as the array would.
            let parts: Vec<&str> = inner.split(',').map(|part| mixdog_js::js_trim(part).trim_matches('\'')).collect();
            if parts.len() > 1 && parts.iter().all(|part| !part.is_empty()) {
                return Ok(Some(parts.into_iter().map(|part| JsonValue::String(part.to_owned())).collect()));
            }
            Ok(None)
        }
    }
}

/// arg-guard.mjs (grep): a null or blank `path`/`root` is absent (the cwd); an array is kept as the scopes and must hold
/// 1-10 non-empty strings; any other non-string is refused.
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
fn guard_scope_args(args: &mut JsonValue) -> Result<(), ToolError> {
    for key in ["path", "root"] {
        if let Some(JsonValue::String(s)) = args.get(key) {
            match parse_string_array_path(s) {
                Ok(Some(items)) => {
                    if let Some(object) = args.as_object_mut() {
                        object.insert(key.to_owned(), JsonValue::Array(items));
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    return Err(invalid(
                        key,
                        "type",
                        format!(
                            "Error: grep arg \"{key}\" is not a valid JSON array ({err}); pass a path string or a JSON array of path strings, e.g. [\"a\", \"b\"]."
                        ),
                    ));
                }
            }
        }
        match args.get(key) {
            Some(JsonValue::Null) => {
                args.as_object_mut().map(|o| o.shift_remove(key));
            }
            Some(JsonValue::String(s)) if mixdog_js::js_trim(s).is_empty() => {
                args.as_object_mut().map(|o| o.shift_remove(key));
            }
            Some(JsonValue::Array(items)) => {
                let non_empty = |v: &JsonValue| v.as_str().is_some_and(|s| !mixdog_js::js_trim(s).is_empty());
                if items.is_empty() || items.len() > GREP_PATH_BATCH_LIMIT || !items.iter().all(non_empty) {
                    let text = format!(
                        "Error: grep arg \"{key}\" must contain 1-{GREP_PATH_BATCH_LIMIT} non-empty path strings ({} given, max {GREP_PATH_BATCH_LIMIT})",
                        items.len()
                    );
                    return Err(invalid(key, "type", text));
                }
            }
            Some(other) if !other.is_string() => {
                let got = super::super::read_legacy::describe_type(other);
                return Err(invalid(key, "type", format!("Error: grep arg \"{key}\" must be string or string[] (got {got})")));
            }
            _ => {}
        }
    }
    Ok(())
}

/// The distinct trimmed paths of an array `path`, in the order given.
fn path_list(args: &JsonValue) -> Vec<String> {
    let mut list: Vec<String> = Vec::new();
    if let Some(JsonValue::Array(items)) = args.get("path") {
        for item in items {
            let p = mixdog_js::js_trim(item.as_str().unwrap_or_default()).to_owned();
            if !p.is_empty() && !list.contains(&p) {
                list.push(p);
            }
        }
    }
    list
}

impl GrepTool {
    /// One grep call's text, its context renderings fitted to `budget` characters.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn answer(
        &self,
        (ctx, sources): GrepIo<'_>,
        args: JsonValue,
        budget: usize,
        fit: Option<usize>,
        complete: &mut bool,
    ) -> Result<AnswerOutcome, ToolError> {
        let patterns = arg_strings(&args, "pattern");
        if patterns.is_empty() || patterns.iter().all(|p| p.is_empty()) {
            return Err(invalid("pattern", "required", "Error: grep requires pattern."));
        }
        // arg-guard.mjs (grep): a null or blank `path`/`root` is absent (the cwd); an array is kept as the scopes and must
        // hold 1-10 non-empty strings; any other non-string is refused.
        let mut args = args;
        guard_scope_args(&mut args)?;
        // search-grep-tool.mjs: two or more distinct paths are independent greps, one `# grep <path>` section each
        // (lib/grep-path-fanout.mjs); one is that path. Each section has the call's context budget, as a call of its own
        // would (a departure from grep-path-fanout.mjs, which divides it by the number of paths).
        if args.get("path").is_some_and(JsonValue::is_array) {
            let mut list = path_list(&args);
            if list.len() > 1 {
                let per_path = budget;
                let mode = mode_of(&args);
                let (pats, note) = pattern_list(&patterns);
                let by_pattern = pats.len() > 1 && mode == Mode::Content;
                if !by_pattern {
                    if let Some(outcome) = self.combined_paths_outcome((ctx, sources), &args, &list, &patterns, per_path).await? {
                        return Ok(outcome);
                    }
                    // `runGrepPathFanout`'s fallback: each path scanned concurrently with per-section retention bounds.
                    let eff_pattern = if pats.len() == 1 { pats[0].clone() } else { combined_regex(&pats) };
                    let window = Window::of(&args, mode);
                    let bound = window.stream_bound(mode);
                    let is_context = mode == Mode::Content && window.context != BARE;
                    let bare_fit = (mode == Mode::Content && window.context == BARE).then_some(BareFit {
                        offset: window.offset,
                        limit: window.limit,
                        cap: per_path,
                        keep: grep_max_bytes().max(per_path),
                        fanout: false,
                    });
                    let collected = futures::future::try_join_all(list.iter().map(|p| {
                        let mut one = args.clone();
                        one["path"] = JsonValue::String(p.clone());
                        let eff_pattern = &eff_pattern;
                        async move {
                            match self.collect_with(ctx, &one, eff_pattern, mode, bound, bare_fit, SearchClass::Interactive).await {
                                Ok(found) => Ok(Ok(found)),
                                Err(e) if matches!(e.code, ToolErrorCode::Cancelled) => Err(e),
                                Err(e) => Ok(Err(e)),
                            }
                        }
                    }))
                    .await?;
                    if collected.iter().any(|item| {
                        item.as_ref().is_ok_and(|found| {
                            found.retained.is_some_and(|r| r.byte_overflowed)
                                || (mode == Mode::Files && files_min_body_exceeds_cap(&found.all, &window, per_path))
                        })
                    }) {
                        return Ok(AnswerOutcome::Overflow(PreCollected::Sections(collected)));
                    }
                    let mut bodies = Vec::with_capacity(list.len());
                    let mut local_complete = true;
                    for item in &collected {
                        match item {
                            Ok(found) => {
                                local_complete &= found.complete && found.errors.is_empty();
                                match Self::page_if_fits(
                                    (ctx, sources),
                                    found,
                                    window,
                                    &eff_pattern,
                                    (mode, false, false),
                                    per_path,
                                    per_path,
                                    Totals::Streamed,
                                )
                                .await
                                {
                                    Ok(Some(body)) => {
                                        let body = if note.is_empty() { body } else { format!("{note}{body}") };
                                        if section_over(&body, per_path) || body.contains(OVERSIZE_MARK) || (is_context && body.contains(PAGED_MARK)) {
                                            return Ok(AnswerOutcome::Overflow(PreCollected::Sections(collected)));
                                        }
                                        bodies.push(body);
                                    }
                                    Ok(None) => return Ok(AnswerOutcome::Overflow(PreCollected::Sections(collected))),
                                    Err(e) if matches!(e.code, ToolErrorCode::Cancelled) => return Err(e),
                                    Err(e) => {
                                        local_complete = false;
                                        if section_over(&e.message_for_model, per_path) {
                                            return Ok(AnswerOutcome::Overflow(PreCollected::Sections(collected)));
                                        }
                                        bodies.push(e.message_for_model);
                                    }
                                }
                            }
                            Err(e) => {
                                local_complete = false;
                                if section_over(&e.message_for_model, per_path) {
                                    return Ok(AnswerOutcome::Overflow(PreCollected::Sections(collected)));
                                }
                                bodies.push(e.message_for_model.clone());
                            }
                        }
                    }
                    let text = fanout_sections(Fanout::Path, &list, &bodies);
                    if section_over(&text, per_path) || text.contains(OVERSIZE_MARK) || (is_context && text.contains(PAGED_MARK)) {
                        return Ok(AnswerOutcome::Overflow(PreCollected::Sections(collected)));
                    }
                    *complete &= local_complete;
                    return Ok(AnswerOutcome::Fit(text));
                }
                // Multi-path + multi-pattern fallback: each path runs its pattern fan-out concurrently within `per_path`.
                let results = futures::future::try_join_all(list.iter().map(|p| {
                    let mut one = args.clone();
                    one["path"] = JsonValue::String(p.clone());
                    let patterns = &patterns;
                    async move {
                        let mut local_sources = SourceCache::default();
                        let mut local_complete = true;
                        match self.answer_one((ctx, &mut local_sources), &one, patterns, per_path, None, &mut local_complete).await {
                            Ok(AnswerOutcome::Fit(text)) => Ok(Some((text, local_complete))),
                            Ok(AnswerOutcome::Overflow(_)) => Ok(None),
                            Err(e) if matches!(e.code, ToolErrorCode::Cancelled) => Err(e),
                            Err(e) => Ok(Some((e.message_for_model, false))),
                        }
                    }
                }))
                .await?;
                let mut bodies = Vec::with_capacity(results.len());
                let mut local_complete = true;
                for item in results {
                    let Some((text, ok)) = item else {
                        return Ok(AnswerOutcome::Overflow(PreCollected::Rescan));
                    };
                    local_complete &= ok;
                    bodies.push(text);
                }
                *complete &= local_complete;
                return Ok(AnswerOutcome::Fit(fanout_sections(Fanout::Path, &list, &bodies)));
            }
            if let Some(one) = list.pop() {
                args["path"] = JsonValue::String(one);
            }
        }
        self.answer_one((ctx, sources), &args, &patterns, budget, fit, complete).await
    }

    async fn answer_one(
        &self,
        io: GrepIo<'_>,
        args: &JsonValue,
        patterns: &[String],
        budget: usize,
        fit: Option<usize>,
        complete: &mut bool,
    ) -> Result<AnswerOutcome, ToolError> {
        let (patterns, note) = pattern_list(patterns);
        let mode = mode_of(args);
        self.answer_patterns(io, args, &patterns, &note, mode, budget, fit, complete).await
    }

    /// One path's answer to its (distinct, capped) patterns.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    #[allow(clippy::too_many_arguments)]
    async fn answer_patterns(
        &self,
        (ctx, sources): GrepIo<'_>,
        args: &JsonValue,
        patterns: &[String],
        note: &str,
        mode: Mode,
        budget: usize,
        fit: Option<usize>,
        complete: &mut bool,
    ) -> Result<AnswerOutcome, ToolError> {
        let args = args.clone();
        let patterns = patterns.to_vec();
        // Node `runGrepPatternFanout`: several content patterns are independent greps, one section
        // each; a match line or block an earlier pattern showed is not repeated.
        if patterns.len() > 1 && mode == Mode::Content {
            // Each pattern's section has the call's budget (a departure from `perPatternCharBudget`, which divides it).
            let per_pattern = budget;
            let window = Window::of(&args, mode);
            let is_context = window.context != BARE;
            match self.combined_patterns((ctx, sources), &args, &patterns, per_pattern).await? {
                CombinedPatterns::Overflow => return Ok(AnswerOutcome::Overflow(PreCollected::Rescan)),
                CombinedPatterns::Answered((raw_bodies, residual, partial)) => {
                    let mut seen = std::collections::HashSet::new();
                    let mut bodies = Vec::with_capacity(raw_bodies.len());
                    for body in &raw_bodies {
                        let deduped = dedupe_fanout_match_lines(body, &mut seen);
                        if section_over(&deduped, per_pattern) || deduped.contains(OVERSIZE_MARK) || (is_context && deduped.contains(PAGED_MARK)) {
                            return Ok(AnswerOutcome::Overflow(PreCollected::Rescan));
                        }
                        bodies.push(deduped);
                    }
                    let mut text = format!("{note}{}", fanout_sections(Fanout::Pattern, &patterns, &bodies));
                    if !residual.is_empty() {
                        // `renderCombinedSections`: lines no pattern claimed are shown, at most 40, not dropped.
                        text.push_str(&format!("\n\n# grep (unattributed matches)\n{}", residual[..residual.len().min(40)].join("\n")));
                    }
                    // The combined scan's one warning closes the answer.
                    if let Some(warning) = &partial {
                        text.push_str(warning);
                    }
                    if section_over(&text, per_pattern) || text.contains(OVERSIZE_MARK) || (is_context && text.contains(PAGED_MARK)) {
                        return Ok(AnswerOutcome::Overflow(PreCollected::Rescan));
                    }
                    if partial.is_some() {
                        *complete = false;
                    }
                    return Ok(AnswerOutcome::Fit(text));
                }
                // `runPerPatternFanout`: each pattern an independent grep, scanned concurrently.
                CombinedPatterns::Declined { skip_prefilter } => {
                    if !skip_prefilter && self.no_candidate_files(ctx, &args, &patterns).await? {
                        return Ok(AnswerOutcome::Fit(format!("{note}{}", no_matches(true))));
                    }
                    let bound = window.stream_bound(mode);
                    let collected = futures::future::try_join_all(patterns.iter().enumerate().map(|(j, pattern)| {
                        let args = &args;
                        // Earlier patterns `0..j` each fit within `per_pattern` bytes, so deduping against them
                        // can remove at most `j * per_pattern` bytes from pattern `j`.
                        let bare_fit = (window.context == BARE).then_some(BareFit {
                            offset: window.offset,
                            limit: window.limit,
                            cap: (j + 1).saturating_mul(per_pattern),
                            keep: grep_max_bytes().max((j + 1).saturating_mul(per_pattern)),
                            fanout: true,
                        });
                        async move {
                            match self.collect_with(ctx, args, pattern, mode, bound, bare_fit, SearchClass::Interactive).await {
                                Ok(found) => Ok(Ok(found)),
                                Err(e) if matches!(e.code, ToolErrorCode::Cancelled) => Err(e),
                                Err(e) => Ok(Err(e)),
                            }
                        }
                    }))
                    .await?;
                    if collected.iter().any(|item| item.as_ref().is_ok_and(|found| found.retained.is_some_and(|r| r.byte_overflowed))) {
                        return Ok(AnswerOutcome::Overflow(PreCollected::Sections(collected)));
                    }
                    let mut seen = std::collections::HashSet::new();
                    let mut bodies = Vec::with_capacity(patterns.len());
                    let mut local_complete = true;
                    // A pattern's failure is its section's text (`runPattern`'s catch, grep-pattern-fanout.mjs:336-339).
                    for (j, (pattern, found)) in patterns.iter().zip(&collected).enumerate() {
                        let raw_body = match found {
                            Ok(found) => {
                                local_complete &= found.complete && found.errors.is_empty();
                                let max_before_dedup = (j + 1).saturating_mul(per_pattern);
                                match Self::page_if_fits(
                                    (ctx, sources),
                                    found,
                                    window,
                                    pattern,
                                    (mode, true, false),
                                    per_pattern,
                                    max_before_dedup,
                                    Totals::Streamed,
                                )
                                .await
                                {
                                    Ok(Some(body)) => body,
                                    Ok(None) => return Ok(AnswerOutcome::Overflow(PreCollected::Sections(collected))),
                                    Err(e) if matches!(e.code, ToolErrorCode::Cancelled) => return Err(e),
                                    Err(e) => {
                                        local_complete = false;
                                        e.message_for_model
                                    }
                                }
                            }
                            Err(e) => {
                                local_complete = false;
                                e.message_for_model.clone()
                            }
                        };
                        let deduped = if arg_bool(&args, "-o") { raw_body } else { dedupe_fanout_match_lines(&raw_body, &mut seen) };
                        if section_over(&deduped, per_pattern) || deduped.contains(OVERSIZE_MARK) || (is_context && deduped.contains(PAGED_MARK)) {
                            return Ok(AnswerOutcome::Overflow(PreCollected::Sections(collected)));
                        }
                        bodies.push(deduped);
                    }
                    let text = format!("{note}{}", fanout_sections(Fanout::Pattern, &patterns, &bodies));
                    if section_over(&text, per_pattern) || text.contains(OVERSIZE_MARK) || (is_context && text.contains(PAGED_MARK)) {
                        return Ok(AnswerOutcome::Overflow(PreCollected::Sections(collected)));
                    }
                    *complete &= local_complete;
                    return Ok(AnswerOutcome::Fit(text));
                }
            }
        }
        let pattern = if patterns.len() == 1 { patterns[0].clone() } else { combined_regex(&patterns) };
        let text = self.search((ctx, sources), &args, &pattern, mode, false, budget, fit, complete).await?;
        Ok(AnswerOutcome::Fit(format!("{note}{text}")))
    }

    /// One grep of `pattern`, rendered. `fanout`: a section of a several-pattern answer, whose
    /// bare match lines carry their file (Node's combined pass, `disableContentGrouping`). `fit`: the byte cap the text must
    /// come within, by delivering fewer whole results ([`Paged`]).
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    #[allow(clippy::too_many_arguments)]
    async fn search(
        &self,
        io: GrepIo<'_>,
        args: &JsonValue,
        pattern: &str,
        mode: Mode,
        fanout: bool,
        budget: usize,
        fit: Option<usize>,
        complete: &mut bool,
    ) -> Result<String, ToolError> {
        let paged = self.search_paged(io, args, pattern, mode, fanout, budget, fit, complete).await?;
        *complete &= !paged.by_cap;
        match (paged.oversize, paged.next) {
            // A result named for being too large is not skipped: the call that goes on after it is given, as a section of a
            // compound answer gives its cursor.
            (true, Some(next)) => {
                Ok(format!("{}\n[the results after it start at offset {next}. Continue with same grep call + {{\"offset\":{next}}}]", paged.text))
            }
            // Rows were dropped to fit the byte cap: the renderer's notice only pages, so the cap is named here.
            (false, Some(next)) if paged.by_cap => {
                let cap = fit.map(format_cap_size).unwrap_or_default();
                Ok(format!("{}\n[response limit {cap} reached after {} result(s); the rest starts at offset {next}]", paged.text, paged.delivered))
            }
            _ => Ok(paged.text),
        }
    }

    /// [`Self::search`] with what the page delivered and where it continues, whether the cut came from the byte cap or
    /// from the result limit. The collected hits are rendered as often as the fit needs; nothing is scanned again. A page
    /// cut to fit is the first `n` results after the offset (a prefix of whole logical units: a match row, a context block
    /// with the matches it covers, a file row, a count row), and the renderer's own paging notice names the offset of the
    /// first one not delivered. When the page would not reach the model inline, it is grouped by file instead
    /// ([`Cut::Grouped`]).
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    #[allow(clippy::too_many_arguments)]
    async fn search_paged(
        &self,
        io: GrepIo<'_>,
        args: &JsonValue,
        pattern: &str,
        mode: Mode,
        fanout: bool,
        budget: usize,
        fit: Option<usize>,
        complete: &mut bool,
    ) -> Result<Paged, ToolError> {
        let window = Window::of(args, mode);
        let bare_fit = (mode == Mode::Content && window.context == BARE)
            .then(|| fit.map(|cap| BareFit { offset: window.offset, limit: window.limit, cap, keep: grep_max_bytes().max(cap), fanout }))
            .flatten();
        // The native search window (serve_search/search.rs `collect_until`): the scan stops one hit past what the call
        // can show, so the length of a cut stream is unknown.
        let collected = self.collect_with(io.0, args, pattern, mode, window.stream_bound(mode), bare_fit, SearchClass::Interactive).await?;
        *complete &= collected.complete && collected.errors.is_empty();
        let (ctx, sources) = io;
        let paged = Self::page((ctx, &mut *sources), &collected, window, pattern, (mode, fanout, Cut::Page), budget, fit, Totals::Streamed).await?;
        if !past_inline(&paged.text) {
            return Ok(paged);
        }
        let shape = (mode, fanout, Cut::Grouped(None));
        Self::page((ctx, sources), &collected, window, pattern, shape, GROUPED_MAX_BYTES, Some(GROUPED_MAX_BYTES), Totals::Streamed).await
    }

    /// Renders `collected` only if the whole requested window fits within `cap` bytes (and in context mode,
    /// without dropping anchors or overflowing); returns `Ok(None)` without building oversized text otherwise.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    #[allow(clippy::too_many_arguments)]
    async fn page_if_fits(
        (ctx, sources): GrepIo<'_>,
        collected: &Collected,
        window: Window,
        pattern: &str,
        (mode, fanout, section): (Mode, bool, bool),
        budget: usize,
        cap: usize,
        totals: Totals,
    ) -> Result<Option<String>, ToolError> {
        let had_any_hits = collected.had_any_hits();
        if !had_any_hits && !collected.errors.is_empty() {
            if collected.all_bad && !fanout {
                let text = collected.errors.join("\n");
                return Err(fail(ToolErrorCode::Failed { reason: text.clone() }, text));
            }
            let text = collected.errors.join("\n");
            return Ok((!section_over(&text, cap)).then_some(text));
        }
        let shape = Shape { mode, single: collected.single && !fanout, fanout, complete: collected.complete, totals };
        let streamed = window.stream_bound(mode).is_some();
        let partial = if collected.complete { String::new() } else { partial_warning(collected.timed_out, collected.scan_errors, streamed) };
        let binary_note = if collected.binary_skipped > 0 {
            format!("\n[{} binary file(s) skipped; text:true searches them]", collected.binary_skipped)
        } else {
            String::new()
        };
        let files = if mode == Mode::Files { Some(file_rows(ctx, &collected.all, &window, shape, Some(cap)).await?) } else { None };
        let counts = if mode == Mode::Count { Some(count_rows(&collected.all, &window, Some(cap))) } else { None };
        let (after_hits, has_more) = match collected.retained {
            Some(meta) => (collected.all.as_slice(), meta.has_more),
            None => (collected.all.get(window.offset..).unwrap_or(&[]), false),
        };
        let available = match (&files, &counts) {
            (Some(f), _) => f.total.saturating_sub(window.offset),
            (_, Some(c)) => c.total_files.saturating_sub(window.offset),
            _ => after_hits.len().saturating_add(usize::from(has_more)),
        };
        let render = PageRender {
            all: &collected.all,
            after_hits,
            available,
            had_any_hits,
            errors: &collected.errors,
            shape,
            pattern,
            budget,
            partial: &partial,
            binary_matched: &collected.binary_matched,
            binary_note: &binary_note,
            files,
            counts,
        };
        if mode == Mode::Content && window.context != BARE {
            let (text, trimmed_to) = render.compose_adaptive((ctx, sources), window, section).await?;
            if trimmed_to.is_some() || section_over(&text, cap) || text.contains(OVERSIZE_MARK) || text.contains(PAGED_MARK) {
                return Ok(None);
            }
            return Ok(Some(text));
        }
        Ok(render.render_if_fits(window, cap))
    }

    /// The page of hits already collected: rendered as `totals` says (a path's own scan is a stream cut at its window; a
    /// section of the combined scan knows its totals and keeps the scan's order), cut to fit `fit`, with what it delivered.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    #[allow(clippy::too_many_arguments)]
    async fn page(
        (ctx, sources): GrepIo<'_>,
        collected: &Collected,
        window: Window,
        pattern: &str,
        (mode, fanout, cut): (Mode, bool, Cut),
        budget: usize,
        fit: Option<usize>,
        totals: Totals,
    ) -> Result<Paged, ToolError> {
        let had_any_hits = collected.had_any_hits();
        if !had_any_hits && !collected.errors.is_empty() {
            // A pattern the parser refused is a failed call, as Node's caller takes it; a missing path is a miss.
            // In a several-pattern answer it fails only its own section.
            if collected.all_bad && !fanout {
                let text = collected.errors.join("\n");
                return Err(fail(ToolErrorCode::Failed { reason: text.clone() }, text));
            }
            return Ok(Paged::whole(collected.errors.join("\n")));
        }
        let shape = Shape { mode, single: collected.single && !fanout, fanout, complete: collected.complete, totals };
        let streamed = window.stream_bound(mode).is_some();
        let partial = if collected.complete { String::new() } else { partial_warning(collected.timed_out, collected.scan_errors, streamed) };
        let binary_note = if collected.binary_skipped > 0 {
            format!("\n[{} binary file(s) skipped; text:true searches them]", collected.binary_skipped)
        } else {
            String::new()
        };
        let files = if mode == Mode::Files { Some(file_rows(ctx, &collected.all, &window, shape, fit).await?) } else { None };
        let counts = if mode == Mode::Count { Some(count_rows(&collected.all, &window, fit)) } else { None };
        let (after_hits, has_more) = match collected.retained {
            Some(meta) => (collected.all.as_slice(), meta.has_more),
            None => (collected.all.get(window.offset..).unwrap_or(&[]), false),
        };
        let available = match (&files, &counts) {
            (Some(f), _) => f.total.saturating_sub(window.offset),
            (_, Some(c)) => c.total_files.saturating_sub(window.offset),
            _ => after_hits.len().saturating_add(usize::from(has_more)),
        };
        let render = PageRender {
            all: &collected.all,
            after_hits,
            available,
            had_any_hits,
            errors: &collected.errors,
            shape,
            pattern,
            budget,
            partial: &partial,
            binary_matched: &collected.binary_matched,
            binary_note: &binary_note,
            files,
            counts,
        };
        // The matches of the page's first file that lie before the page.
        let before_first = match (collected.retained, after_hits.first()) {
            (Some(meta), _) => meta.skipped_in_first,
            (None, Some((_, first))) => collected.all[..window.offset].iter().filter(|(_, hit)| hit.path == first.path).count(),
            (None, None) => 0,
        };
        let grouped = match (cut, fit) {
            (Cut::Grouped(place), Some(cap)) if mode == Mode::Content && !after_hits.is_empty() => Some((place, cap)),
            _ => None,
        };
        if let Some((place, cap)) = grouped.filter(|_| window.context == BARE) {
            return Ok(match render.render_if_fits(window, cap) {
                Some(text) => Paged::of(text, &window, available),
                None => render.compose_grouped(window, cap, place, before_first),
            });
        }
        if mode != Mode::Content || window.context == BARE {
            let paged = render.fit_non_adaptive(window, fit);
            // A list of files or counts is in its order: a shorter page of it, of the rows already ordered.
            if cut == Cut::Page && mode != Mode::Content && past_inline(&paged.text) {
                return Ok(render.fit_non_adaptive(window, Some(GROUPED_MAX_BYTES)));
            }
            return Ok(paged);
        }
        // A section of a compound answer is always the first `limit` results after its offset, none dropped out of order by
        // the context budget or skipped: what the renderer cannot fit is cut by the page below, and the cursor names it.
        let (text, trimmed_to) = render.compose_adaptive((ctx, sources), window, cut != Cut::Page).await?;
        let Some(cap) = fit.filter(|cap| text.len() > *cap) else {
            return Ok(match trimmed_to {
                Some(shown) => {
                    let delivered = shown.min(available);
                    let next = (delivered < available).then_some(window.offset + delivered);
                    Paged { text, next, delivered, oversize: false, by_cap: true }
                }
                None => Paged::of(text, &window, available),
            });
        };
        if let Some((place, cap)) = grouped {
            return Ok(render.compose_grouped(window, cap, place, before_first));
        }
        let upper = if window.limit == usize::MAX { available } else { window.limit.min(available) }.max(1);
        let (mut low, mut high, mut best, mut failed_one) = (1usize, upper, None::<(usize, String)>, None::<String>);
        while low <= high {
            let mid = low + (high - low) / 2;
            let (page, _) = render.compose_adaptive((ctx, sources), Window { limit: mid, ..window }, true).await?;
            if page.len() <= cap {
                best = Some((mid, page));
                low = mid + 1;
            } else if mid == 1 {
                failed_one = Some(page);
                break;
            } else {
                high = mid - 1;
            }
        }
        match best {
            Some((delivered, text)) => {
                let delivered = delivered.min(available);
                let next = (delivered < available).then_some(window.offset + delivered);
                Ok(Paged { text, next, delivered, oversize: false, by_cap: delivered < upper })
            }
            None => {
                let one = match failed_one {
                    Some(one) => one,
                    None => render.compose_adaptive((ctx, sources), Window { limit: 1, ..window }, true).await?.0,
                };
                let first = one.lines().next().unwrap_or_default();
                let at = unit_location(first);
                // It is named, not skipped; the page goes on after it.
                let next = (available > 1).then_some(window.offset + 1);
                Ok(Paged { text: oversize_notice(cap, window.offset, first, at), next, delivered: 0, oversize: true, by_cap: true })
            }
        }
    }

    /// A call over several paths and/or patterns, delivered as sections in a deterministic order (paths in the order
    /// given, each with the patterns in the order given), each with the cap a call of its own would have and cut to whole
    /// results when it passes it. A section that ends before its results do names its own cursor: `section` (the index in
    /// that order) with `offset` (its first undelivered result), the exact call that continues it; a call given `section`
    /// delivers that section alone. `None` when the call has a single section.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn fanout_paged(
        &self,
        (ctx, sources): GrepIo<'_>,
        args: &JsonValue,
        cap: usize,
        pre: Option<PreCollected>,
        cut: Cut,
        complete: &mut bool,
    ) -> Result<Option<String>, ToolError> {
        let (patterns, note) = pattern_list(&arg_strings(args, "pattern"));
        let mode = mode_of(args);
        let by_pattern = patterns.len() > 1 && mode == Mode::Content;
        let list = path_list(args);
        let by_path = list.len() > 1;
        if !by_pattern && !by_path {
            return Ok(None);
        }
        let pats: Vec<String> = if by_pattern || patterns.len() == 1 { patterns } else { vec![combined_regex(&patterns)] };
        // The paths the combined scan takes keep its order and totals, as in the answer they continue (a file list is in scan
        // order there, not newest first); the others are searched one by one.
        let (mut combined, mut pre_sections) = match pre {
            Some(PreCollected::CombinedPaths(pattern, sections)) => (Some((pattern, sections)), None),
            Some(PreCollected::Sections(sections)) => (None, Some(sections.into_iter())),
            Some(PreCollected::Rescan) | None => {
                let combined = if by_path && !by_pattern { self.combined_collect(ctx, args, &list, &arg_strings(args, "pattern")).await? } else { None };
                (combined, None)
            }
        };
        let paths: Vec<Option<String>> = if by_path { list.into_iter().map(Some).collect() } else { vec![None] };
        let total = paths.len() * pats.len();
        let resumed = args.get("section").is_some();
        let (start, given) = (arg_u64(args, "section").unwrap_or(0) as usize, arg_u64(args, "offset").unwrap_or(0) as usize);
        if start >= total {
            return Err(invalid(
                "section",
                "range",
                format!("Error: grep arg \"section\" is {start}, but this call has {total} section(s) (0-{}).", total - 1),
            ));
        }
        let label_of = |i: usize, j: usize| match (&paths[i], by_pattern) {
            (Some(path), true) => {
                format!("{} pattern:{}", super::super::patch_guard::normalize_output_path(path), serde_json::to_string(&pats[j]).unwrap_or_default())
            }
            (Some(path), false) => super::super::patch_guard::normalize_output_path(path),
            (None, _) => format!("pattern:{}", serde_json::to_string(&pats[j]).unwrap_or_default()),
        };
        let reserve = |label: &str| "# grep \n".len() + label.len() + 180 + label.len() + 2;
        let mut sections = Vec::new();
        for section in start..if resumed { start + 1 } else { total } {
            let (i, j) = (section / pats.len(), section % pats.len());
            // `section` given: its offset is the first section's alone; none: Node's, every section's.
            let mut one = args.clone();
            if let Some(object) = one.as_object_mut() {
                object.shift_remove("section");
                object.insert("offset".to_owned(), JsonValue::from(given));
                object.insert("pattern".to_owned(), JsonValue::String(pats[j].clone()));
                if let Some(path) = &paths[i] {
                    object.insert("path".to_owned(), JsonValue::String(path.clone()));
                }
            }
            let label = label_of(i, j);
            let window = Window::of(&one, mode);
            let (found, pattern, totals) = if let Some((pattern, sections)) = &mut combined {
                let (all, single) = std::mem::take(&mut sections[i]);
                let collected = Collected {
                    all,
                    retained: None,
                    complete: true,
                    timed_out: false,
                    scan_errors: 0,
                    binary_skipped: 0,
                    binary_matched: Vec::new(),
                    errors: Vec::new(),
                    single,
                    all_bad: false,
                };
                (Ok(collected), pattern.as_str(), Totals::Combined)
            } else if let Some(found) = pre_sections.as_mut().and_then(Iterator::next) {
                (found, pats[j].as_str(), Totals::Streamed)
            } else {
                let room = cap.saturating_sub(reserve(&label)).max(1);
                let bare_fit = (mode == Mode::Content && window.context == BARE).then_some(BareFit {
                    offset: window.offset,
                    limit: window.limit,
                    cap: room,
                    keep: grep_max_bytes().max(room),
                    fanout: by_pattern,
                });
                match self.collect_with(ctx, &one, &pats[j], mode, window.stream_bound(mode), bare_fit, SearchClass::Interactive).await {
                    Err(e) if matches!(e.code, ToolErrorCode::Cancelled) => return Err(e),
                    found => (found, pats[j].as_str(), Totals::Streamed),
                }
            };
            sections.push(SectionHits {
                place: Place { section, in_one_path: by_pattern.then_some(j), alone: resumed },
                label,
                found,
                pattern: pattern.to_owned(),
                window,
                totals,
            });
        }
        for found in sections.iter().filter_map(|s| s.found.as_ref().ok()) {
            *complete &= found.complete && found.errors.is_empty();
        }
        let kind = match (by_path, by_pattern) {
            (true, true) => "sections",
            (true, false) => "paths",
            _ => "patterns",
        };
        let mut text = Self::render_sections((ctx, &mut *sources), &sections, total, (mode, by_pattern, cut), (cap, &reserve), kind, complete).await?;
        if cut == Cut::Section && past_inline(&text) {
            let shape = (mode, by_pattern, Cut::Grouped(None));
            text = Self::render_sections((ctx, sources), &sections, total, shape, (GROUPED_MAX_BYTES, &reserve), kind, complete).await?;
        }
        Ok(Some(format!("{note}{text}")))
    }

    /// The sections' hits rendered under their headers, each with the cap (`cap`) or, grouped, with its share of it.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn render_sections(
        (ctx, sources): GrepIo<'_>,
        sections: &[SectionHits],
        total: usize,
        (mode, by_pattern, cut): (Mode, bool, Cut),
        (cap, reserve): (usize, &(dyn Fn(&str) -> usize + Sync)),
        kind: &str,
        complete: &mut bool,
    ) -> Result<String, ToolError> {
        let grouped = matches!(cut, Cut::Grouped(_));
        let (mut parts, mut missed) = (Vec::<String>::new(), Vec::<(usize, &String)>::new());
        let mut unshown = Unshown::default();
        let (mut left, mut used) = (cap, 0);
        for (at, hits) in sections.iter().enumerate() {
            let SectionHits { place, label, found, pattern, window, totals } = hits;
            if !unshown.is_empty() {
                if found.as_ref().is_ok_and(Collected::found_nothing) {
                    missed.push((place.section, label));
                } else {
                    unshown.push(hits, mode);
                }
                continue;
            }
            // A path heading names the file its rows are of, so only one with a pattern is cut.
            let header = match super::super::common::byte_prefix(label, GROUPED_HEADING_MAX) {
                short if grouped && by_pattern && short.len() < label.len() => format!("# grep {short}…\n"),
                _ => format!("# grep {label}\n"),
            };
            // The sections of a grouped answer share one size, and what one leaves goes to those after it.
            let (cap, room, cut) = if grouped {
                let share = (left / (sections.len() - at)).max(GROUPED_SECTION_MIN.min(GROUPED_SECTIONS_MAX / total));
                (share, share.saturating_sub(header.len() + 2), Cut::Grouped(Some(*place)))
            } else {
                (cap, cap.saturating_sub(reserve(label)), cut)
            };
            let outcome = match found {
                Ok(found) if *totals == Totals::Combined && found.all.is_empty() => Ok(Paged::whole(no_matches(true))),
                Ok(found) => {
                    let shape = (mode, by_pattern && *totals == Totals::Streamed, cut);
                    Self::page((ctx, &mut *sources), found, *window, pattern, shape, room.max(512), Some(room.max(1)), *totals).await
                }
                Err(e) => {
                    *complete = false;
                    Ok(Paged::whole(e.message_for_model.clone()))
                }
            };
            let paged = match outcome {
                Ok(paged) => paged,
                Err(e) if matches!(e.code, ToolErrorCode::Cancelled) => return Err(e),
                Err(e) => {
                    *complete = false;
                    Paged::whole(e.message_for_model)
                }
            };
            // Node drops from a later pattern's section the lines an earlier one showed; a cursor cannot know what an earlier
            // response showed, so here each section is its own complete result and a line two patterns match is in both.
            let body = paged.text;
            if body == no_matches(true) || body == no_matches(false) {
                missed.push((place.section, label));
                continue;
            }
            if body.trim().is_empty() {
                continue;
            }
            let mut part = String::with_capacity(header.len() + body.len() + usize::from(paged.next.is_some()) * 160);
            part.push_str(&header);
            part.push_str(&body);
            // The section ends where its results do not: whatever cut it (the byte cap, the result limit, or a result
            // named instead of shown), its cursor is the first result after what was delivered or named.
            if let Some(next) = paged.next {
                *complete &= !paged.by_cap;
                let reached = if paged.by_cap { format!("response limit {}", format_cap_size(cap)) } else { format!("result limit {}", window.limit) };
                let _ = write!(
                    part,
                    "\n[{reached} reached after {} result(s); this section goes on at offset {next}. Continue with same grep call + {{\"section\":{},\"offset\":{next}}}]",
                    paged.delivered, place.section,
                );
            }
            if grouped {
                *complete &= !paged.by_cap;
                if !parts.is_empty() && used + part.len() > GROUPED_SECTIONS_MAX {
                    *complete = false;
                    unshown.push(hits, mode);
                    continue;
                }
            }
            left = left.saturating_sub(part.len());
            used += part.len() + 2;
            parts.push(part);
        }
        parts.extend(unshown.write(sections.first().map_or(0, |s| s.window.offset)));
        if !missed.is_empty() {
            let labels = serde_json::to_string(&missed.iter().map(|(_, label)| label).collect::<Vec<_>>()).unwrap_or_default();
            parts.push(if missed.len() == total && parts.is_empty() {
                no_matches(true)
            } else if grouped && labels.len() > GROUPED_MISSED_MAX {
                let numbers: Vec<usize> = missed.iter().map(|(section, _)| *section).collect();
                format!("{} section numbers={}", no_matches(true), serde_json::to_string(&numbers).unwrap_or_default())
            } else {
                format!("{} {kind}={labels}", no_matches(true))
            });
        }
        Ok(parts.join("\n\n"))
    }

    /// grep-pattern-fanout.mjs `runCombinedFanout`: one scan carrying every pattern over a folder, its lines attributed
    /// to each pattern they match, when every pattern compiles as a JavaScript regex. It keeps `min(4000, max(400,
    /// (offset + limit + 4) × patterns))` lines (300 per pattern when unlimited); past that, or over a file, a missing
    /// path or a pattern the scan refuses, it declines. Its sections know their totals.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn combined_patterns(&self, (ctx, sources): GrepIo<'_>, args: &JsonValue, patterns: &[String], budget: usize) -> Result<CombinedPatterns, ToolError> {
        // A combined match drops other patterns' overlapping substrings on the same line.
        if arg_bool(args, "-o") {
            return Ok(CombinedPatterns::Declined { skip_prefilter: true });
        }
        // `new RegExp(p, request.caseInsensitive ? 'i' : '')`, `caseInsensitive` being `args['-i'] === true`.
        let flags = if args.get("-i") == Some(&JsonValue::Bool(true)) { "i" } else { "" };
        let Ok(regexes) = patterns.iter().map(|p| mixdog_js::JsRegex::new(p, flags)).collect::<Result<Vec<_>, _>>() else {
            return Ok(CombinedPatterns::Declined { skip_prefilter: false });
        };
        let window = Window::of(args, Mode::Content);
        if multiline_mode(args) {
            return Ok(CombinedPatterns::Declined { skip_prefilter: false });
        }
        let per_window = if window.limit == usize::MAX { 300 } else { window.offset.saturating_add(window.limit).saturating_add(4) };
        let cap = per_window.saturating_mul(patterns.len()).clamp(400, 4000);
        // `combinedBulkHint`: sent as a bulk search unless a glob or a type narrows it (grep-pattern-fanout.mjs:249).
        let class = if arg_strings(args, "glob").is_empty() && arg_str(args, "type").is_none() { SearchClass::Bulk } else { SearchClass::Interactive };
        let Some(mut found) = declined_on_failure(self.collect_with(ctx, args, &combined_regex(patterns), Mode::Content, Some(cap + 1), None, class).await)?
        else {
            return Ok(CombinedPatterns::Declined { skip_prefilter: false });
        };
        if !found.errors.is_empty() || found.single || found.binary_skipped > 0 || !found.binary_matched.is_empty() {
            return Ok(CombinedPatterns::Declined { skip_prefilter: true });
        }
        // `runCombinedFanout`: a partial scan (its deadline cut it, or a file could not be read) keeps the lines it found
        // (the server's window, at most the cap) and declines only when it found none; one that ran past its cap
        // declines.
        let partial = found.timed_out || found.scan_errors > 0;
        if partial {
            if found.all.is_empty() {
                return Ok(CombinedPatterns::Declined { skip_prefilter: false });
            }
            found.all.truncate(cap);
        } else if !found.complete || found.all.len() > cap {
            return Ok(CombinedPatterns::Declined { skip_prefilter: !found.all.is_empty() });
        }
        let Some((by_pattern, residual)) = attribute_combined(&found.all, &regexes) else {
            return Ok(CombinedPatterns::Declined { skip_prefilter: !found.all.is_empty() });
        };
        let mut bodies = Vec::with_capacity(patterns.len());
        for (j, (pattern, indices)) in patterns.iter().zip(&by_pattern).enumerate() {
            if indices.is_empty() {
                bodies.push(no_matches(!partial));
                continue;
            }
            let shape = Shape { mode: Mode::Content, single: false, fanout: true, complete: !partial, totals: Totals::Combined };
            if window.context == BARE {
                let after = indices.get(window.offset..).unwrap_or(&[]);
                let shown = after.len().min(window.limit);
                let max_before_dedup = (j + 1).saturating_mul(budget);
                let mut state = BareLenState::new(shape);
                let mut body_len = 0usize;
                for &idx in &after[..shown] {
                    let (label, hit) = &found.all[idx];
                    body_len = state.push(label.as_str(), hit);
                    if body_len > max_before_dedup {
                        return Ok(CombinedPatterns::Overflow);
                    }
                }
                let known = shape.complete;
                let notice_len = if after.len() > shown || !known {
                    paging_notice_len(shown, window.offset + after.len(), known, window.offset, window.offset + shown)
                } else {
                    0
                };
                let total_len = body_len + notice_len;
                if total_len > max_before_dedup {
                    return Ok(CombinedPatterns::Overflow);
                }
                let mut out = String::with_capacity(total_len);
                write_bare_fanout(&mut out, after[..shown].iter().map(|&idx| &found.all[idx]));
                if after.len() > shown || !known {
                    write_paging_notice(&mut out, shown, window.offset + after.len(), known, window.offset, window.offset + shown);
                }
                bodies.push(empty_page(out, known, shape.totals));
            } else {
                let (body, trimmed_to) =
                    adaptive_body_from((ctx, sources), indices.len(), indices.iter().map(|&idx| &found.all[idx]), &window, shape, pattern, budget, false)
                        .await?;
                if trimmed_to.is_some() || body.contains(OVERSIZE_MARK) || body.contains(PAGED_MARK) {
                    return Ok(CombinedPatterns::Overflow);
                }
                bodies.push(body);
            }
        }
        Ok(CombinedPatterns::Answered((bodies, residual, partial.then(|| partial_warning(found.timed_out, found.scan_errors, true)))))
    }

    /// grep-pattern-fanout.mjs `fanoutPrefilterCandidates`: before the per-pattern greps, one files-with-matches scan of
    /// every pattern over a folder; when it completes with no file the call is one no-match answer. A file, a missing
    /// path or a scan error leaves the per-pattern greps to answer.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn no_candidate_files(&self, ctx: &ToolContext, args: &JsonValue, patterns: &[String]) -> Result<bool, ToolError> {
        // Sent as a bulk search (grep-pattern-fanout.mjs:76).
        let Some(found) = declined_on_failure(self.collect_with(ctx, args, &combined_regex(patterns), Mode::Files, Some(1), None, SearchClass::Bulk).await)?
        else {
            return Ok(false);
        };
        Ok(found.complete && found.errors.is_empty() && !found.single && found.all.is_empty() && found.binary_skipped == 0 && found.binary_matched.is_empty())
    }

    /// Whether `raw` names an existing file (a missing path or a stat failure is left to the scan to answer).
    async fn names_a_file(&self, ctx: &ToolContext, raw: &str) -> bool {
        let Ok(Ok(abs)) = super::super::read::guarded_target(ctx, raw).await else { return false };
        matches!(guarded(ctx, "grep", ctx.files.stat(ctx.io.interactive, abs)).await, Ok(Ok(stat)) if stat.kind == EntryKind::File)
    }

    /// Every root's hits (at most `bound` in all, in scan order), labelled and sorted.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    #[allow(clippy::too_many_arguments)]
    async fn collect_with(
        &self,
        ctx: &ToolContext,
        args: &JsonValue,
        pattern: &str,
        mode: Mode,
        bound: Option<usize>,
        bare_fit: Option<BareFit>,
        class: SearchClass,
    ) -> Result<Collected, ToolError> {
        let mut roots = arg_strings(args, "path");
        if roots.is_empty() {
            roots.push(".".to_owned());
        }
        let globs = arg_strings(args, "glob");
        let root_fit = (roots.len() == 1).then_some(bare_fit).flatten();
        let mut all: Vec<(Label, Hit)> = Vec::new();
        let mut retained = None;
        let mut complete = true;
        let mut errors: Vec<String> = Vec::new();
        let mut single = false;
        let mut all_bad = true;
        let mut timed_out = false;
        let mut scan_errors = 0;
        let mut binary_skipped = 0usize;
        let mut binary_matched = Vec::new();
        for raw in &roots {
            let left = bound.map(|n| n.saturating_sub(all.len()));
            // A bulk scan (a fan-out's prefilter or combined pass, `bulkHint`) takes its turn on the broad-search gate as
            // Node's client makes it (search-admission.mjs `isBroadSearchRequest`); the others pass it.
            // Node's fan-out stats the path first and declines a path that is not a folder before any scan is sent
            // (`fanoutPrefilterCandidates`, `streamCombinedLines`: `if (!preStat.isDirectory()) return null`), so a bulk pass over
            // one file never takes a turn on the gate: it is answered as the decline it is (`single`).
            if class == SearchClass::Bulk && roots.len() == 1 && self.names_a_file(ctx, raw).await {
                single = true;
                continue;
            }
            let scanned = if class == SearchClass::Bulk {
                broad_search(ctx, BROAD_REFUSALS[3], |budget| self.run_one_root(ctx, (raw, args, pattern, &globs), (mode, left, class), root_fit, None, budget))
                    .await?
            } else {
                self.run_one_root(ctx, (raw, args, pattern, &globs), (mode, left, class), root_fit, None, u64::MAX).await?
            };
            complete &= scanned.complete;
            timed_out |= scanned.timed_out;
            scan_errors += scanned.scan_errors;
            binary_skipped += scanned.binary_skipped;
            if let Some(matched) = scanned.binary_matched {
                binary_matched.push(matched);
            }
            single = scanned.single_file && roots.len() == 1;
            if !scanned.error.is_empty() {
                all_bad &= scanned.bad_pattern;
                errors.push(scanned.error);
                continue;
            }
            if scanned.retained.is_some() {
                retained = scanned.retained;
            }
            all.extend(scanned.hits);
            if mode == Mode::Files && bound.is_some_and(|n| all.len() >= n.max(1)) {
                break;
            }
        }
        if retained.is_none() {
            sort_hits(&mut all, mode);
        }
        Ok(Collected { all, retained, complete, timed_out, scan_errors, binary_skipped, binary_matched, errors, single, all_bad })
    }

    /// grep-path-fanout.mjs `runCombinedPathFanout`: one scan over every path, attributed back to each path's section,
    /// when the call is one pattern outside `count` mode over existing, non-glob, non-share paths none of which lies in
    /// another and which share one filter set. The scan keeps `min(4000, max(400, (offset + limit + 4) × paths))` hits
    /// (300 per path when unlimited); past that, or when a path cannot be scanned, it declines (`None`) and every path is
    /// searched on its own. Its sections know their totals.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn combined_paths_outcome(
        &self,
        (ctx, sources): GrepIo<'_>,
        args: &JsonValue,
        list: &[String],
        patterns: &[String],
        budget: usize,
    ) -> Result<Option<AnswerOutcome>, ToolError> {
        let Some((pattern, sections)) = self.combined_collect(ctx, args, list, patterns).await? else { return Ok(None) };
        let mode = mode_of(args);
        let window = Window::of(args, mode);
        let is_context = mode == Mode::Content && window.context != BARE;
        let mut bodies = Vec::with_capacity(sections.len());
        for (hits, is_file) in &sections {
            if hits.is_empty() {
                bodies.push(no_matches(true));
                continue;
            }
            let shape = Shape { mode, single: *is_file, fanout: false, complete: true, totals: Totals::Combined };
            if mode == Mode::Content && window.context == BARE {
                let after_hits = hits.get(window.offset..).unwrap_or(&[]);
                let render = PageRender {
                    all: hits,
                    after_hits,
                    available: after_hits.len(),
                    had_any_hits: true,
                    errors: &[],
                    shape,
                    pattern: &pattern,
                    budget,
                    partial: "",
                    binary_matched: &[],
                    binary_note: "",
                    files: None,
                    counts: None,
                };
                let Some(body) = render.render_if_fits(window, budget) else {
                    return Ok(Some(AnswerOutcome::Overflow(PreCollected::CombinedPaths(pattern, sections))));
                };
                bodies.push(body);
            } else if mode == Mode::Files {
                let files = file_rows(ctx, hits, &window, shape, Some(budget)).await?;
                let available = files.total.saturating_sub(window.offset);
                let render = PageRender {
                    all: hits,
                    after_hits: &[],
                    available,
                    had_any_hits: true,
                    errors: &[],
                    shape,
                    pattern: &pattern,
                    budget,
                    partial: "",
                    binary_matched: &[],
                    binary_note: "",
                    files: Some(files),
                    counts: None,
                };
                let Some(body) = render.render_if_fits(window, budget) else {
                    return Ok(Some(AnswerOutcome::Overflow(PreCollected::CombinedPaths(pattern, sections))));
                };
                bodies.push(body);
            } else {
                let (body, trimmed_to) = adaptive_body((ctx, sources), hits, &window, shape, &pattern, budget, false).await?;
                if trimmed_to.is_some() || section_over(&body, budget) || body.contains(OVERSIZE_MARK) || body.contains(PAGED_MARK) {
                    return Ok(Some(AnswerOutcome::Overflow(PreCollected::CombinedPaths(pattern, sections))));
                }
                bodies.push(body);
            }
        }
        let text = fanout_sections(Fanout::Path, list, &bodies);
        if section_over(&text, budget) || text.contains(OVERSIZE_MARK) || (is_context && text.contains(PAGED_MARK)) {
            return Ok(Some(AnswerOutcome::Overflow(PreCollected::CombinedPaths(pattern, sections))));
        }
        Ok(Some(AnswerOutcome::Fit(text)))
    }

    /// The scan of [`Self::combined_paths_outcome`]: the single pattern and each path's hits (in scan order, with whether the path is
    /// a file), or `None` when the call is not one the combined scan takes.
    #[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
    async fn combined_collect(
        &self,
        ctx: &ToolContext,
        args: &JsonValue,
        list: &[String],
        patterns: &[String],
    ) -> Result<Option<(String, Vec<(Vec<(Label, Hit)>, bool)>)>, ToolError> {
        let mode = mode_of(args);
        let single: Vec<&String> = patterns.iter().filter(|p| !p.is_empty()).collect();
        // `combinedPathRequest`: no `multiline: true`, one pattern, nothing ripgrep's default engine
        // refuses (arg-guard.mjs `hasUnsupportedRipgrepRegex`).
        let [pattern] = single.as_slice() else { return Ok(None) };
        if mode == Mode::Count || multiline_mode(args) || UNSUPPORTED_REGEX.is_match(pattern) {
            return Ok(None);
        }
        let window = Window::of(args, mode);
        let globs = arg_strings(args, "glob");
        let include_noise = arg_bool(args, "include_noise");
        // `resolvePathRoots`, then `combinedPathRgArgs`' one-filter-set rule: a path inside a noise directory keeps
        // that directory, and a file operand drops the globs.
        let mut roots = Vec::with_capacity(list.len());
        for raw in list {
            if has_glob_magic(raw) || is_unc_or_smb(raw) {
                return Ok(None);
            }
            let Ok(abs) = super::super::read::guarded_target(ctx, raw).await? else {
                return Ok(None);
            };
            let Ok(stat) = guarded(ctx, "grep", ctx.files.stat(ctx.io.interactive, abs.clone())).await? else {
                return Ok(None);
            };
            let is_file = stat.kind == EntryKind::File;
            let kept: Vec<&str> = if include_noise {
                Vec::new()
            } else {
                NOISE_DIRS.iter().copied().filter(|n| abs.as_path().components().any(|c| c.as_os_str() == *n)).collect()
            };
            let rules = (kept, if is_file { Vec::new() } else { globs.clone() });
            roots.push((raw, abs, is_file, rules));
        }
        if roots.windows(2).any(|w| w[0].3 != w[1].3) {
            return Ok(None);
        }
        let key = |p: &AbsPath| {
            let s = fwd(p.as_path());
            let s = s.trim_end_matches('/').to_owned();
            if cfg!(windows) { s.to_lowercase() } else { s }
        };
        for (i, a) in roots.iter().enumerate() {
            for b in &roots[i + 1..] {
                let (l, r) = (key(&a.1), key(&b.1));
                if l == r || l.starts_with(&format!("{r}/")) || r.starts_with(&format!("{l}/")) {
                    return Ok(None);
                }
            }
        }
        let per_window = if window.limit == usize::MAX { 300 } else { window.offset.saturating_add(window.limit).saturating_add(4) };
        let cap = per_window.saturating_mul(roots.len()).clamp(400, 4000);
        enum CombinedAbort {
            Decline,
            Error(ToolError),
        }
        let shared_seen = AtomicUsize::new(0);
        let scans = futures::future::try_join_all(roots.iter().map(|(raw, _, _, _)| {
            let globs = &globs;
            let shared_seen = &shared_seen;
            async move {
                let scanned = self
                    .run_one_root(ctx, (raw, args, pattern, globs), (mode, Some(cap + 1), SearchClass::Interactive), None, Some((shared_seen, cap)), u64::MAX)
                    .await;
                match declined_on_failure(scanned) {
                    Ok(Some(s))
                        if !s.budget_exceeded
                            && s.complete
                            && s.error.is_empty()
                            && s.hits.len() <= cap
                            && s.binary_skipped == 0
                            && s.binary_matched.is_none() =>
                    {
                        Ok(s)
                    }
                    Ok(_) => Err(CombinedAbort::Decline),
                    Err(e) => Err(CombinedAbort::Error(e)),
                }
            }
        }))
        .await;
        let scans = match scans {
            Ok(scans) => scans,
            Err(CombinedAbort::Decline) => {
                if ctx.cancel.is_cancelled() {
                    return Err(cancelled());
                }
                return Ok(None);
            }
            Err(CombinedAbort::Error(e)) => return Err(e),
        };
        let mut sections = Vec::with_capacity(roots.len());
        let mut seen = 0usize;
        for Scanned { mut hits, single_file: is_file, .. } in scans {
            seen += hits.len();
            if seen > cap {
                return Ok(None);
            }
            sort_hits(&mut hits, mode);
            sections.push((hits, is_file));
        }
        Ok(Some((pattern.to_string(), sections)))
    }
}
