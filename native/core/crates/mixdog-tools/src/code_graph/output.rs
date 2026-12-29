//! What `executeCodeGraphTool` wraps around every answer (`code-graph/dispatch.mjs`): the warning
//! about files the graph could not index, then the output budget (`capLineOrientedToolOutput`
//! with `_codeGraphBudgetFooter`, `shared/tool-output-limit.mjs`).
#![allow(clippy::disallowed_methods, reason = "blocking filesystem reads; the whole call runs on the graph helper's build thread (engine::GraphEngine::query)")]

use std::path::{Path, PathBuf};

use mixdog_graph_host::wire::SourceSpan;
use serde_json::Value;

use super::args::Args;
use super::graph::{Graph, Node};
use crate::fs::common::{cap_marker, format_cap_size};

pub(super) fn shift_sources(sources: &mut [SourceSpan], lines: usize) {
    for span in sources {
        span.rows.start += lines;
        span.rows.end += lines;
    }
}

#[derive(Default)]
pub(super) struct Sections {
    pub text: String,
    pub sources: Vec<SourceSpan>,
    newlines: usize,
}

impl Sections {
    pub fn push(&mut self, header: &str, body: &str, mut sources: Vec<SourceSpan>) {
        if !self.text.is_empty() {
            self.text.push_str("\n\n");
            self.newlines += 2;
        }
        self.text.push_str(header);
        self.newlines += header.matches('\n').count();
        shift_sources(&mut sources, self.newlines);
        self.sources.extend(sources);
        self.text.push_str(body);
        self.newlines += body.matches('\n').count();
    }
}

/// The files a call's graphs held unindexed (`options._parseWarnings`), keyed by absolute path
/// in the order first seen, plus any unverified-input disclosures.
#[derive(Default)]
pub(super) struct Warnings {
    parse_errors: Vec<(PathBuf, String)>,
    unverified: Vec<String>,
}

impl Warnings {
    pub fn is_empty(&self) -> bool {
        self.parse_errors.is_empty() && self.unverified.is_empty()
    }

    pub fn collect(&mut self, root: &Path, graph: &Graph) {
        // Every answer from a graph that had to leave files out says so, empty results and `imports` included: what concerns
        // a file that is not there is unknown, not absent. (The one place the reason is attached.)
        if graph.incomplete() {
            let note = graph.incomplete_note();
            if !self.unverified.contains(&note) {
                self.unverified.push(note);
            }
        }
        graph.nodes.iter().for_each(|node| self.note(root, node));
    }

    pub fn note_unverified_manifests(&mut self, root: &Path, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        let mut names: Vec<String> = Vec::new();
        for path in paths {
            let shown = super::dispatch::display_rel(path, root);
            let shown = if shown.is_empty() { path.to_string_lossy().replace('\\', "/") } else { shown };
            if !names.contains(&shown) {
                names.push(shown);
            }
        }
        let note = format!(
            "graph incomplete: {} manifest(s) changed while the query ran (first: {}); import edges may not reflect current manifests",
            names.len(),
            names.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
        );
        if !self.unverified.contains(&note) {
            self.unverified.push(note);
        }
    }

    /// A part the answer leaves out, told above it.
    pub fn note_left_out(&mut self, note: String) {
        self.unverified.push(note);
    }

    fn note(&mut self, root: &Path, node: &Node) {
        if node.parse_error.is_empty() {
            return;
        }
        let (abs, text) = (root.join(&node.rel), format!("{}: {}", node.rel, node.parse_error));
        match self.parse_errors.iter_mut().find(|(seen, _)| *seen == abs) {
            Some(slot) => slot.1 = text,
            None => self.parse_errors.push((abs, text)),
        }
    }

    /// `raw` under the warning that results are partial (the first five files named).
    pub(super) fn prefix(&self, raw: String) -> String {
        let mut omitted = String::new();
        for reason in &self.unverified {
            omitted.push_str("[warning] ");
            omitted.push_str(reason);
            omitted.push('\n');
        }
        if self.parse_errors.is_empty() {
            return format!("{omitted}{raw}");
        }
        let shown: Vec<&str> = self.parse_errors.iter().take(5).map(|(_, text)| text.as_str()).collect();
        format!("{omitted}[warning] {} source file(s) could not be indexed; graph results are partial:\n{}\n{raw}", self.parse_errors.len(), shown.join("\n"))
    }
}

/// The page of a longer list an answer holds, one line a row: what an answer cut at the budget goes on from.
pub(super) struct Listing {
    /// The lines before the first row.
    pub head: usize,
    /// The rows of the list before the page.
    pub start: usize,
    pub rows: usize,
    pub total: usize,
}

impl Listing {
    /// The page `page` of a list of `total`, `limit` rows a page, after `head` lines; `None` past its end.
    pub fn page(page: usize, limit: usize, total: usize, head: usize) -> Option<Self> {
        let start = (page - 1).saturating_mul(limit);
        (start < total).then(|| Self { head, start, rows: limit.min(total - start), total })
    }

    /// `# <mode> page N, items A-B of T`.
    pub fn heading(&self, what: &str, page: usize) -> String {
        format!("# {what} page {page}, items {}-{} of {}", self.start + 1, self.start + self.rows, self.total)
    }

    /// What tells how many rows follow the page `page` and the call that goes on with them; `None` after the last.
    pub fn rest(&self, what: &str, page: usize) -> Option<String> {
        let more = self.total - self.start - self.rows;
        (more > 0).then(|| format!("... +{more} more of {} {what} (pass page:{} to continue)", self.total, page + 1))
    }

    /// Of an answer cut after `kept` lines: how many of them to keep, and what tells what is left out and the call that goes
    /// on with the next row. A page starts at a multiple of its limit, so the answer ends at a row where one does.
    fn cut(&self, kept: usize, cap: usize) -> Option<(usize, String)> {
        let fit = kept.saturating_sub(self.head).min(self.rows);
        if fit == 0 || self.start + fit == self.total {
            return None;
        }
        let (shown, limit) =
            (1..=fit).rev().find_map(|shown| Some((shown, (fit.div_ceil(2)..=fit).rev().find(|limit| (self.start + shown).is_multiple_of(*limit))?)))?;
        let next = self.start + shown;
        let footer = format!(
            "[output capped at {}; rows {}-{next} of {}; pass limit:{limit} page:{} to continue]",
            format_cap_size(cap),
            self.start + 1,
            self.total,
            next / limit + 1
        );
        Some((kept - (fit - shown), footer))
    }
}

/// `executeCodeGraphTool`'s result for the dispatcher's `raw` text.
#[cfg(test)]
pub(super) fn wrap(raw: String, warnings: &Warnings, args: &Args) -> String {
    wrap_with_status(raw, warnings, args, max_bytes(), &mut Vec::new(), None).0
}

pub(super) fn wrap_with_status(
    raw: String,
    warnings: &Warnings,
    args: &Args,
    cap: usize,
    sources: &mut Vec<SourceSpan>,
    listing: Option<Listing>,
) -> (String, bool) {
    if let Some(offset) = args.node_offset
        && let Some(row) = raw.lines().skip_while(|line| caller_range(line).is_none()).nth(2).filter(|row| row.starts_with("  "))
    {
        sources.clear();
        return caller_chunk(row, offset, cap);
    }
    let raw_len = raw.len();
    let answer = warnings.prefix(raw);
    let warned = answer[..answer.len() - raw_len].matches('\n').count();
    shift_sources(sources, warned);
    let listing = listing.map(|listing| Listing { head: listing.head + warned, ..listing });
    let (text, kept) = cap_to(answer, cap, args, listing.as_ref());
    if let Some(kept) = kept {
        sources.retain_mut(|span| {
            span.rows.end = span.rows.end.min(kept);
            !span.rows.is_empty()
        });
    }
    (text, kept.is_none())
}

fn caller_chunk(row: &str, offset: usize, cap: usize) -> (String, bool) {
    let Some(rest) = row.get(offset..) else {
        return ("Error: node_offset is past the entry or not a UTF-8 boundary; use a returned offset".to_owned(), false);
    };
    if rest.len() <= cap {
        return (rest.to_owned(), offset == 0);
    }
    let reserve = format!("\n[node_offset:{} for more]", row.len()).len();
    let chunk = &rest[..rest.floor_char_boundary(cap.saturating_sub(reserve))];
    if chunk.is_empty() {
        return ("Error: caller byte budget is too small for a recovery chunk".to_owned(), false);
    }
    (format!("{chunk}\n[node_offset:{} for more]", offset + chunk.len()), false)
}

/// `CODE_GRAPH_OUTPUT_MAX_BYTES`'s default.
const DEFAULT_MAX_BYTES: usize = 30 * 1024;
const MAX_BYTES_ENV: &str = "MIXDOG_CODE_GRAPH_OUTPUT_MAX_BYTES";

/// `positiveEnvInt`: `parseInt` of the variable when that is a positive number, else the default.
pub(super) fn max_bytes() -> usize {
    std::env::var(MAX_BYTES_ENV).ok().and_then(|raw| super::util::positive_leading_int(&raw)).unwrap_or(DEFAULT_MAX_BYTES)
}

/// On a cut, return the number of whole lines kept, excluding the footer.
fn cap_to(answer: String, cap: usize, args: &Args, listing: Option<&Listing>) -> (String, Option<usize>) {
    if answer.len() <= cap {
        return (answer, None);
    }
    // `split(/\r?\n/)`
    let mut lines: Vec<&str> = answer.split('\n').collect();
    let last = lines.len() - 1;
    for line in &mut lines[..last] {
        *line = line.strip_suffix('\r').unwrap_or(line);
    }
    let (mut lo, mut hi) = (0usize, lines.len());
    let mut best = String::new();
    let mut kept_lines = 0;
    while lo <= hi {
        let mid = (lo + hi) / 2;
        let (kept, footer) = match page_footer(args, &lines[..mid], &lines[mid..], cap) {
            Some(footer) => (mid, footer),
            None => listing.and_then(|listing| listing.cut(mid, cap)).unwrap_or_else(|| (mid, footer(args, &lines[..mid], cap))),
        };
        let candidate = if kept == 0 { footer } else { format!("{}\n{footer}", lines[..kept].join("\n")) };
        if candidate.len() <= cap {
            best = candidate;
            kept_lines = kept;
            lo = mid + 1;
        } else if mid == 0 {
            break;
        } else {
            hi = mid - 1;
        }
    }
    if !best.is_empty() {
        return (best, Some(kept_lines));
    }
    let footer = page_footer(args, &[], &lines, cap).unwrap_or_else(|| footer(args, &[], cap));
    (footer[..footer.floor_char_boundary(cap)].to_owned(), Some(0))
}

fn caller_range(line: &str) -> Option<(&str, usize, usize, usize)> {
    let (heading, nodes) = line.strip_prefix("# transitive callers of ")?.rsplit_once(", nodes ")?;
    let (symbol, _) = heading.rsplit_once(" (depth=")?;
    let (from, rest) = nodes.split_once('-')?;
    let (to, total) = rest.split_once(" of ")?;
    let (total, _) = total.split_once(';')?;
    Some((symbol, from.parse().ok()?, to.parse().ok()?, total.parse().ok()?))
}

/// Use absolute node numbers (`limit:1`) for all sections whose rows or NEXT
/// were cut. Keep the instructions scoped; a page number alone is ambiguous.
fn page_footer(args: &Args, kept: &[&str], omitted: &[&str], cap: usize) -> Option<String> {
    if args.mode != "callers" || args.depth.unwrap_or(1.0) < 2.0 {
        return None;
    }
    let lines = |index: usize| kept.get(index).or_else(|| omitted.get(index.saturating_sub(kept.len()))).copied();
    let symbols = args.symbol_list();
    let files = args.file_list();
    let federated = kept.iter().chain(omitted).filter(|line| line.starts_with("# project ")).count() > 1;
    let mut continuations = Vec::new();
    for (at, &line) in kept.iter().chain(omitted).enumerate() {
        let Some((symbol, first, last, total)) = caller_range(line) else { continue };
        // Only the contiguous indented node rows belong to this header.
        let end = at.saturating_add(2).saturating_add(last.saturating_sub(first).saturating_add(1));
        if end < kept.len() || (end == kept.len() && last == total) {
            continue;
        }
        let shown = kept.len().saturating_sub(at + 2);
        let mut resume = first.saturating_add(shown);
        let narrowed = symbols.len() <= 1 && files.len() <= 1;
        let row_too_large = resume <= last && lines(at + 2 + shown).is_some_and(|row| row.len() >= cap);
        let oversized = row_too_large || (shown == 0 && narrowed && args.user_limit() == Some(1));
        let recovery = oversized.then_some(resume);
        if oversized {
            resume = resume.saturating_add(1);
        }
        if resume > total && recovery.is_none() {
            continue;
        }
        let file = (0..at)
            .rev()
            .filter_map(lines)
            .find_map(|l| l.strip_prefix("# file ").or_else(|| l.strip_prefix("# callers ")).filter(|f| files.iter().any(|candidate| candidate == *f)));
        let mut target = String::new();
        if symbols.len() > 1 {
            target.push_str(&format!(" symbols:[{}]", Value::from(symbol)));
        }
        if files.len() > 1
            && let Some(file) = file
        {
            target.push_str(&format!(" files:[{}]", Value::from(file)));
        }
        if federated
            && files.is_empty()
            && let Some(cwd) =
                (0..at).rev().filter_map(lines).find_map(|line| line.strip_prefix("# project ")?.strip_suffix(']')?.rsplit_once(" [").map(|(_, cwd)| cwd))
        {
            target.push_str(&format!(" cwd:{}", Value::from(cwd)));
        }
        if let Some(page) = recovery {
            let next = if resume <= total { format!("; then page:{resume} without node_offset") } else { String::new() };
            continuations.push(format!("limit:1 page:{page}{target} node_offset:0{next}"));
        } else {
            continuations.push(format!("limit:1 page:{resume}{target}"));
        }
    }
    if continuations.is_empty() {
        return None;
    }
    let full = format!("[Continue callers: {}; keep other args]", continuations.join(" | "));
    if full.len() <= cap {
        return Some(full);
    }
    let compact = format!("[{}]", continuations.join(" | "));
    if compact.len() <= cap {
        return Some(compact);
    }
    // More scopes than can fit in a footer: replay the original page for each
    // scope separately, rather than silently losing the later sections.
    Some(if federated && files.is_empty() {
        "[Callers cut: rerun each symbol in each project at the original page/limit]".to_owned()
    } else {
        "[Callers cut: rerun each symbol/file pair at the original page/limit]".to_owned()
    })
}

/// `_codeGraphBudgetFooter`: a batch call names the item it was inside of when the cut came.
fn footer(args: &Args, kept: &[&str], cap: usize) -> String {
    let limit = format_cap_size(cap);
    let symbols = args.symbol_list();
    let (label, targets) = if symbols.is_empty() { ("files", args.file_list()) } else { ("symbols", symbols) };
    if targets.len() > 1 {
        let header = format!("# {} ", args.mode);
        let mut current = 0;
        for line in kept {
            if let Some(name) = line.strip_prefix(&header).filter(|name| !name.is_empty())
                && let Some(index) = targets.iter().position(|target| target == name)
            {
                current = index;
            }
        }
        let rest = Value::from(targets[current..].to_vec()).to_string();
        return cap_marker(&limit, &format!("{label} from index {current} not fully shown"), None, &format!("re-query {label}={rest} separately"));
    }
    let shown = match targets.first() {
        Some(target) => format!("remainder for {}={} omitted", &label[..label.len() - 1], Value::from(target.as_str())),
        None => "remainder omitted".to_owned(),
    };
    let hint = if matches!(args.mode.as_str(), "outline" | "references") {
        "scope with files, or use page with a smaller limit"
    } else {
        "scope with files, a narrower mode, or a smaller depth/limit"
    };
    cap_marker(&limit, &shown, None, hint)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{Args, cap_to};

    fn numbered_lines(count: usize) -> String {
        (1..=count).map(|n| format!("row {n:02} {}", "x".repeat(40))).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn a_capped_callers_page_resumes_at_the_first_omitted_node_not_the_next_old_page() {
        let args = Args::parse(&json!({ "mode": "callers", "symbols": ["f"], "depth": 2, "limit": 3, "page": 2 }));
        let header = "# transitive callers of f (depth=2) — page 2, nodes 4-6 of 12; INDENTED children are ITS callers\nf";
        let first = "  one\tsrc/a.mjs:12";
        let second = format!("  {}\tsrc/a.mjs:13", "long".repeat(30));
        let answer = format!("{header}\n{first}\n{second}\n  three\tsrc/a.mjs:14\n# NEXT — keep the same callers arguments and set page:3");
        let shown = cap_to(answer, 200, &args, None).0;
        assert!(shown.contains(first), "{shown}");
        assert!(shown.ends_with("[Continue callers: limit:1 page:5; keep other args]"), "{shown}");
    }

    #[test]
    fn an_answer_over_the_budget_keeps_whole_lines_and_names_what_was_left_out() {
        let answer = numbered_lines(20);
        let args = Args::parse(&json!({ "mode": "outline", "files": "src/a.mjs" }));
        let capped = cap_to(answer.clone(), 400, &args, None).0;
        let footer = "[output capped at 400 bytes; remainder for file=\"src/a.mjs\" omitted; narrow: scope with files, or use page with a smaller limit]";
        let kept = capped.strip_suffix(footer).and_then(|body| body.strip_suffix('\n')).expect("the footer closes the answer");
        assert!(capped.len() <= 400);
        assert!(answer.starts_with(kept) && kept.lines().count() >= 1 && kept.lines().count() < 20, "{capped}");
        assert!(answer.lines().take(kept.lines().count()).eq(kept.lines()), "only whole lines are kept");
        // One more line would have gone over the budget.
        let one_more = answer.lines().take(kept.lines().count() + 1).collect::<Vec<_>>().join("\n");
        assert!(one_more.len() + 1 + footer.len() > 400);
    }
}
