//! Adaptive grep context. Page in file order, then prioritize rare pattern branches within the page.
//! Broad automatic pages use match rows instead of opening every file for surrounding source.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::pin::Pin;

use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::fs::{FileBytes, FileStat};
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_js::utf16_len;

use super::common::guarded;

mod source;

#[cfg(test)]
use source::Source;
pub(super) use source::SourceCache;

/// `GREP_AUTO_CONTEXT_BEFORE` / `GREP_AUTO_CONTEXT_AFTER` (path-utils.mjs); the automatic window's `maxContext` is the
/// latter (`GREP_AUTO_CONTEXT_LINES`).
const AUTO_BEFORE: u64 = 8;
const AUTO_AFTER: u64 = 12;
const FOCUSED_BEFORE: u64 = 4;
const FOCUSED_AFTER: u64 = 7;
const FOCUSED_RAW_BLOCKS: usize = 3;
const COMPACT_ANCHOR_CONTENT_MAX: usize = 400;
/// `Number.MAX_SAFE_INTEGER`: the priority of an anchor no ranked branch matched.
const NO_PRIORITY: u64 = 9_007_199_254_740_991;

/// Model-facing cap of grep in context mode: `MIXDOG_GREP_CONTEXT_OUTPUT_MAX_BYTES`, else grep's own.
pub(super) fn context_max_bytes() -> usize {
    static MAX: std::sync::LazyLock<usize> = std::sync::LazyLock::new(|| {
        let own = super::common::grep_max_bytes();
        crate::env_int::positive_env_int(std::env::var("MIXDOG_GREP_CONTEXT_OUTPUT_MAX_BYTES").ok().as_deref(), own)
    });
    *MAX
}

/// One match the search found: its display path, file, line and (clipped) text.
pub(super) struct Match<'a> {
    pub label: &'a str,
    pub path: &'a AbsPath,
    pub line: u64,
    pub text: String,
}

struct Anchor<'a> {
    path: &'a str,
    abs: &'a AbsPath,
    line: u64,
    content: String,
    order: usize,
    priority: u64,
    /// `compactAnchorContent` of `content`, made the first time the anchor is shown as a `path:line` row: fitting lays
    /// the same anchors out again after every dropped one.
    compact: std::sync::OnceLock<String>,
}

impl Anchor<'_> {
    fn compact(&self) -> &str {
        self.compact.get_or_init(|| compact_anchor_content(&self.content))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Span {
    pub before: u64,
    pub after: u64,
}

/// The lines of a window, borrowed from the anchors and the sources read once for the call.
enum Lines<'a> {
    /// The match line alone, as the search clipped it (its file was not read, or the line is not in what was read).
    Lone(&'a str),
    /// The lines `start..=end` of a file's read lines, every one of them present.
    Run(&'a HashMap<u64, String>),
    /// Windows of both kinds joined.
    Mixed(Vec<&'a str>),
}

struct Block<'a> {
    path: &'a str,
    match_line: u64,
    start: u64,
    end: u64,
    lines: Lines<'a>,
    priority: u64,
    order: usize,
}

impl<'a> Block<'a> {
    fn each(&self, mut line: impl FnMut(&'a str)) {
        match &self.lines {
            Lines::Lone(only) => line(only),
            Lines::Run(source) => (self.start..=self.end).for_each(|n| line(source[&n].as_str())),
            Lines::Mixed(lines) => lines.iter().for_each(|l| line(l)),
        }
    }

    fn listed(&self) -> Vec<&'a str> {
        let mut lines = Vec::new();
        self.each(|line| lines.push(line));
        lines
    }

    /// `# path:line [lines a-b]` and the lines under it, each as `n\ttext`.
    fn write(&self, out: &mut impl std::fmt::Write, path: &str) {
        let _ = write!(out, "# {path}:{} [lines {}-{}]", self.match_line, self.start, self.end);
        let mut n = self.start;
        self.each(|line| {
            let _ = write!(out, "\n{n}\t{line}");
            n += 1;
        });
    }
}

/// The UTF-16 length of what is written to it (what the budget is counted in).
struct Utf16Length(usize);

impl std::fmt::Write for Utf16Length {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        self.0 += utf16_len(text);
        Ok(())
    }
}

/// `grepPagingNotice`.
pub(super) fn paging_notice(shown: usize, total: usize, known: bool, omitted: usize, offset: usize, next: usize) -> String {
    let mut notice = String::new();
    write_paging_notice(&mut notice, shown, total, known, omitted, offset, next);
    notice
}

fn write_paging_notice(out: &mut String, shown: usize, total: usize, known: bool, omitted: usize, offset: usize, next: usize) {
    use std::fmt::Write;
    let _ = if shown == 0 {
        if known {
            write!(out, "[0 of {total} shown; offset:{offset} past end]")
        } else {
            write!(out, "[0 shown, results partial; offset:{offset} beyond streamed window; narrow path/glob/pattern]")
        }
    } else if omitted == 0 && known {
        Ok(())
    } else if known {
        write!(out, "\n[{shown} of {total} shown; offset:{next} for the rest]")
    } else {
        write!(out, "\n[{shown} shown, more exist; offset:{next} for the rest]")
    };
}

/// Result of [`expand`]: rendered context text, and when the character budget dropped anchors from
/// the selected page, how many anchors were shown (`Some(shown)`).
pub(super) struct Expanded {
    pub text: String,
    pub trimmed_to: Option<usize>,
}

/// `expandGrepAnchorContextOutput`: the rendered text, empty when there is no anchor. `limit` `usize::MAX` is no limit;
/// `requested` is absent for the automatic window.
#[allow(clippy::too_many_arguments)]
#[allow(clippy::result_large_err, reason = "preserve the canonical ToolError/FsError payload and exact filesystem-tool error contract without API boxing")]
pub(super) async fn expand(
    io: (&ToolContext, &mut SourceCache),
    matches: Vec<Match<'_>>,
    pattern: &str,
    case_insensitive: bool,
    offset: usize,
    limit: usize,
    known: bool,
    requested: Option<Span>,
    char_budget: usize,
    prefix: bool,
    fanout: bool,
) -> Result<Expanded, ToolError> {
    let mut anchors = distinct_anchors(matches);
    rank_anchors(&mut anchors, pattern, case_insensitive);
    let total = anchors.len();
    if total == 0 {
        return Ok(Expanded { text: String::new(), trimmed_to: None });
    }
    if offset >= total {
        return Ok(Expanded { text: paging_notice(0, total, known, 0, offset, offset), trimmed_to: None });
    }
    let overview = requested.is_none() && anchors.chunk_by(|a, b| a.abs == b.abs).nth(FOCUSED_RAW_BLOCKS).is_some();
    anchors.drain(..offset);
    let page = select_page(anchors, offset, limit);
    let selected = page.anchors;
    let notice = paging_notice(page.shown, total, known, page.omitted, offset, page.next);
    if selected.is_empty() {
        return Ok(Expanded { text: notice, trimmed_to: None });
    }
    let budget = char_budget.max(512);
    if overview {
        let mut notice = notice;
        let mut shown = selected.len();
        if !prefix {
            shown = fit_prefix(shown, total, known, offset, &mut notice, |n, notice| {
                let mut length = Utf16Length(utf16_len(notice));
                write_overview(&mut length, &selected[..n], fanout);
                length.0 <= budget
            });
        }
        let mut text = String::new();
        write_overview(&mut text, &selected[..shown], fanout);
        text.push_str(&notice);
        return Ok(Expanded { text, trimmed_to: (shown < selected.len()).then_some(shown) });
    }
    let span = requested.unwrap_or(if total == 1 { Span { before: AUTO_BEFORE, after: AUTO_AFTER } } else { Span { before: 2, after: 2 } });
    let (ctx, sources) = io;
    sources.load(ctx, &selected, span).await?;
    Ok(fit(selected, sources, span, requested.is_some(), budget, notice, total, known, offset, prefix))
}

fn distinct_anchors(matches: Vec<Match<'_>>) -> Vec<Anchor<'_>> {
    let mut anchors: Vec<Anchor<'_>> = Vec::with_capacity(matches.len());
    let mut seen = std::collections::HashSet::with_capacity(matches.len());
    for m in matches {
        if !seen.insert((m.path, m.line)) {
            continue;
        }
        let order = anchors.len();
        anchors.push(Anchor { path: m.label, abs: m.path, line: m.line, content: m.text, order, priority: NO_PRIORITY, compact: std::sync::OnceLock::new() });
    }
    anchors
}

struct Page<'a> {
    anchors: Vec<Anchor<'a>>,
    shown: usize,
    omitted: usize,
    next: usize,
}

/// The page of anchors after `offset`, always as a file-order prefix so no anchor is skipped or repeated across pages.
fn select_page(mut anchors: Vec<Anchor<'_>>, offset: usize, limit: usize) -> Page<'_> {
    let shown = limit.min(anchors.len());
    let omitted = anchors.len() - shown;
    anchors.truncate(shown);
    Page { anchors, shown, omitted, next: offset + shown }
}

/// `rankAnchors`: with two or more branches (top-level alternatives of the unwrapped pattern), an anchor's priority is
/// the hit count of the rarest branch it matches.
fn rank_anchors(anchors: &mut [Anchor<'_>], pattern: &str, case_insensitive: bool) {
    let (source, shell_ignores_case) = unwrap_pattern_shell(pattern);
    let ignore_case = case_insensitive || shell_ignores_case;
    let branches: Vec<Option<mixdog_js::JsRegex>> = split_top_level_alternatives(&source)
        .into_iter()
        .filter(|b| !b.is_empty())
        .map(|b| mixdog_js::JsRegex::new(&b, if ignore_case { "i" } else { "" }).ok())
        .collect();
    if branches.len() <= 1 {
        return;
    }
    let matches = |anchor: &Anchor<'_>, i: usize| branches[i].as_ref().is_some_and(|b| b.is_match(&anchor.content));
    // The first pass holds the branches an anchor matches in its `priority`, as bits; one past the 64th is matched again.
    let mut hits = vec![0u64; branches.len()];
    for anchor in anchors.iter_mut() {
        let mut matched = 0u64;
        for (i, count) in hits.iter_mut().enumerate() {
            if matches(anchor, i) {
                *count += 1;
                if i < 64 {
                    matched |= 1 << i;
                }
            }
        }
        anchor.priority = matched;
    }
    for anchor in anchors.iter_mut() {
        let matched = anchor.priority;
        anchor.priority =
            (0..branches.len()).filter(|&i| if i < 64 { matched & (1 << i) != 0 } else { matches(anchor, i) }).map(|i| hits[i]).min().unwrap_or(NO_PRIORITY);
    }
}

fn split_top_level_alternatives(source: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let (mut start, mut depth, mut in_class, mut escaped) = (0usize, 0usize, false, false);
    for (index, ch) in source.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            _ if in_class => in_class = ch != ']',
            '[' => in_class = true,
            '(' => depth += 1,
            ')' if depth > 0 => depth -= 1,
            '|' if depth == 0 => {
                parts.push(source[start..index].to_owned());
                start = index + 1;
            }
            _ => {}
        }
    }
    if parts.is_empty() {
        return vec![source.to_owned()];
    }
    parts.push(source[start..].to_owned());
    parts
}

/// `groupEnclosesWhole`: the leading `(` closes at the last character.
fn group_encloses_whole(source: &str) -> bool {
    let (mut depth, mut escaped, mut in_class) = (0i64, false, false);
    let last = source.char_indices().last().map_or(0, |(i, _)| i);
    for (index, ch) in source.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        match ch {
            '\\' => escaped = true,
            _ if in_class => in_class = ch != ']',
            '[' => in_class = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 && index < last {
                    return false;
                }
            }
            _ => {}
        }
    }
    depth == 0
}

/// `unwrapPatternShell`: leading inline flag groups and one fully enclosing group stripped (at most eight passes),
/// with whether an inline `i` asked for case-insensitive branches.
fn unwrap_pattern_shell(pattern: &str) -> (String, bool) {
    static FLAGS: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^\(\?([a-zA-Z]+(?:-[a-zA-Z]+)?)\)").expect("a fixed pattern"));
    static PREFIX: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^\?(?:<[^=!][^>]*>|([a-zA-Z]+(?:-[a-zA-Z]+)?)?:)").expect("a fixed pattern"));
    let mut source = pattern.to_owned();
    let mut ignore_case = false;
    let has_i = |flags: &str| flags.split('-').next().unwrap_or_default().contains('i');
    for _ in 0..8 {
        if let Some(group) = FLAGS.captures(&source) {
            ignore_case |= has_i(&group[1]);
            source = source[group[0].len()..].to_owned();
            continue;
        }
        if !(source.starts_with('(') && source.ends_with(')')) || !group_encloses_whole(&source) {
            break;
        }
        let mut inner = source[1..source.len() - 1].to_owned();
        if inner.starts_with('?') {
            let Some(prefix) = PREFIX.captures(&inner) else { break };
            ignore_case |= prefix.get(1).is_some_and(|f| has_i(f.as_str()));
            inner = inner[prefix[0].len()..].to_owned();
        }
        source = inner;
    }
    (source, ignore_case)
}

#[cfg(test)]
pub(super) fn thread_alloc_count() -> usize {
    tests::alloc_count::count()
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) mod alloc_count {
        use std::alloc::{GlobalAlloc, Layout, System};
        use std::cell::Cell;

        thread_local! {
            static BYTES: Cell<usize> = const { Cell::new(0) };
            static ALLOCS: Cell<usize> = const { Cell::new(0) };
        }

        fn add(bytes: usize) {
            let _ = BYTES.try_with(|b| b.set(b.get() + bytes));
            let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
        }

        /// Bytes this thread has allocated so far, a grown block counted at its new size.
        pub(in super::super) fn allocated() -> usize {
            BYTES.with(Cell::get)
        }

        /// Count of allocations/reallocations on this thread so far.
        pub(in super::super) fn count() -> usize {
            ALLOCS.with(Cell::get)
        }

        struct Counting;

        unsafe impl GlobalAlloc for Counting {
            unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
                add(layout.size());
                // SAFETY: the caller upholds `GlobalAlloc::alloc`'s contract, which `System` shares.
                unsafe { System.alloc(layout) }
            }
            unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
                add(layout.size());
                // SAFETY: the caller upholds `GlobalAlloc::alloc_zeroed`'s contract, which `System` shares.
                unsafe { System.alloc_zeroed(layout) }
            }
            unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
                add(new_size);
                // SAFETY: the caller upholds `GlobalAlloc::realloc`'s contract, which `System` shares.
                unsafe { System.realloc(ptr, layout, new_size) }
            }
            unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
                // SAFETY: the caller upholds `GlobalAlloc::dealloc`'s contract, which `System` shares.
                unsafe { System.dealloc(ptr, layout) }
            }
        }

        #[global_allocator]
        static COUNTING: Counting = Counting;
    }

    #[test]
    fn context_fit_allocates_in_proportion_to_its_output() {
        let abs = AbsPath::new(if cfg!(windows) { "C:\\big.rs" } else { "/big.rs" }).expect("an absolute path");
        let text = |n: u64| {
            let call = if n % 400 == 0 {
                "needle_b"
            } else if n % 40 == 0 {
                "needle_a"
            } else {
                "plain"
            };
            format!("    let value_{n} = {call}(input_{n}, {n});")
        };
        let hits: Vec<u64> = (1..=20_000u64).filter(|n| n % 40 == 0).collect();
        let mut source = Source::default();
        for &n in &hits {
            for line in n - AUTO_BEFORE..=n + AUTO_AFTER {
                source.lines.entry(line).or_insert_with(|| text(line));
            }
        }
        let mut sources = SourceCache::default();
        sources.0.insert(abs.clone(), Some(source));
        let matches: Vec<Match<'_>> = hits.iter().map(|&n| Match { label: "big.rs", path: &abs, line: n, text: text(n) }).collect();

        // The process-wide collator is built on first use (about 1 MiB), not per call.
        let _ = mixdog_js::locale_compare("big.rs", "big.rs");

        let start = alloc_count::allocated();
        let mut anchors = distinct_anchors(matches);
        rank_anchors(&mut anchors, "needle_a|needle_b", false);
        let total = anchors.len();
        let page = select_page(anchors, 0, usize::MAX);
        let notice = paging_notice(page.shown, total, true, page.omitted, 0, page.next);
        let out = fit(page.anchors, &sources, Span { before: AUTO_BEFORE, after: AUTO_AFTER }, false, 16_000, notice, total, true, 0, false).text;
        let allocated = alloc_count::allocated() - start;

        eprintln!("grep context: {} anchors, {} output bytes, {allocated} bytes allocated", hits.len(), out.len());
        assert!(out.contains("# Additional matches"), "the large page takes the focused layout");
        // The fit drops one anchor per pass here, hundreds of passes: a layout rebuilt per pass costs thousands of times the
        // output, one held across passes a small multiple of it.
        assert!(allocated <= 32 * out.len(), "{allocated} bytes allocated for {} bytes of output", out.len());
    }
}

/// `sourceBlock`: the anchor's window as far as its source has lines, or the match line alone.
fn source_block<'a>(anchor: &'a Anchor<'_>, source: Option<&'a HashMap<u64, String>>, span: Span) -> Block<'a> {
    let Some(lines) = source.filter(|l| l.contains_key(&anchor.line)) else {
        return Block {
            path: anchor.path,
            match_line: anchor.line,
            start: anchor.line,
            end: anchor.line,
            lines: Lines::Lone(anchor.content.as_str()),
            priority: anchor.priority,
            order: anchor.order,
        };
    };
    let mut start = anchor.line.saturating_sub(span.before).max(1);
    let mut end = anchor.line + span.after;
    while start < anchor.line && !lines.contains_key(&start) {
        start += 1;
    }
    while end > anchor.line && !lines.contains_key(&end) {
        end -= 1;
    }
    // The window ends before the first line that was not read.
    let held = (start..=end).take_while(|n| lines.contains_key(n)).count() as u64;
    let end = start + held - 1;
    Block { path: anchor.path, match_line: anchor.line, start, end, lines: Lines::Run(lines), priority: anchor.priority, order: anchor.order }
}

/// `mergeBlocks`, in place: overlapping or touching windows of a file joined (the higher-priority match line heads them),
/// then ordered by priority and first appearance. Equal windows keep the order the anchors had when they were listed:
/// first appearance, or rank when `ranked`.
fn merge_blocks(blocks: &mut Vec<Block<'_>>, ranked: bool) {
    blocks.sort_unstable_by(|a, b| {
        mixdog_js::locale_compare(a.path, b.path)
            .then(a.start.cmp(&b.start))
            .then(a.end.cmp(&b.end))
            .then_with(|| if ranked { a.priority.cmp(&b.priority).then(a.order.cmp(&b.order)) } else { a.order.cmp(&b.order) })
    });
    blocks.dedup_by(|block, prev| {
        if prev.path != block.path || block.start > prev.end + 1 {
            return false;
        }
        // The joined window is the earlier one's lines, then the later one's past where they overlap. Two runs of the same
        // read lines are the run over both; anything else is listed.
        let same_run = matches!((&prev.lines, &block.lines), (Lines::Run(a), Lines::Run(b)) if std::ptr::eq(*a, *b));
        if !same_run {
            let mut overlap = (prev.end + 1).saturating_sub(block.start);
            if !matches!(prev.lines, Lines::Mixed(_)) {
                prev.lines = Lines::Mixed(prev.listed());
            }
            if let Lines::Mixed(lines) = &mut prev.lines {
                block.each(|line| {
                    if overlap > 0 {
                        overlap -= 1;
                    } else {
                        lines.push(line);
                    }
                });
            }
        }
        prev.end = prev.end.max(block.end);
        if block.priority < prev.priority || (block.priority == prev.priority && block.order < prev.order) {
            prev.match_line = block.match_line;
            prev.priority = block.priority;
            prev.order = block.order;
        }
        true
    });
    blocks.sort_unstable_by(|a, b| a.priority.cmp(&b.priority).then(a.order.cmp(&b.order)));
}

/// Group the chosen blocks by file, in the order of each file's highest-ranked block.
fn write_blocks(out: &mut impl std::fmt::Write, blocks: &[Block<'_>]) {
    let mut started = false;
    let mut emit = |block: &Block<'_>, first: bool| {
        if started {
            let _ = out.write_char('\n');
        }
        block.write(out, if first { block.path } else { "" });
        started = true;
    };
    if blocks.is_sorted_by_key(|b| b.order) || blocks.windows(2).all(|pair| pair[0].path == pair[1].path) {
        for group in blocks.chunk_by(|a, b| a.path == b.path) {
            for (i, block) in group.iter().enumerate() {
                emit(block, i == 0);
            }
        }
        return;
    }
    let mut groups = Vec::<Vec<&Block<'_>>>::new();
    let mut positions = HashMap::new();
    for block in blocks {
        let index = *positions.entry(block.path).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[index].push(block);
    }
    for group in groups {
        for (i, block) in group.into_iter().enumerate() {
            emit(block, i == 0);
        }
    }
}

/// The merged blocks of `selected`, written over `blocks`.
fn blocks_for<'a>(blocks: &mut Vec<Block<'a>>, selected: &[&'a Anchor<'a>], sources: &'a SourceCache, span: Span, ranked: bool) {
    blocks.clear();
    blocks.extend(selected.iter().map(|a| source_block(a, sources.0.get(a.abs).and_then(Option::as_ref).map(|s| &s.lines), span)));
    merge_blocks(blocks, ranked);
}

fn anchor_priority(a: &Anchor<'_>, b: &Anchor<'_>) -> Ordering {
    a.priority.cmp(&b.priority).then(a.order.cmp(&b.order))
}

fn write_overview(out: &mut impl std::fmt::Write, selected: &[Anchor<'_>], fanout: bool) {
    // Pattern sections deduplicate by path and line, so each of their matches needs its own key.
    if fanout {
        let mut ranked = Vec::new();
        rank_prefix(&mut ranked, selected);
        for (i, a) in ranked.iter().enumerate() {
            if i > 0 {
                let _ = out.write_char('\n');
            }
            let _ = write!(out, "{}:{}:{}", a.path, a.line, a.content);
        }
        return;
    }
    let mut files: Vec<_> =
        selected.chunk_by(|a, b| a.abs == b.abs).map(|hits| (hits.iter().min_by(|a, b| anchor_priority(a, b)).expect("nonempty file group"), hits)).collect();
    files.sort_unstable_by(|a, b| anchor_priority(a.0, b.0));
    for (i, (best, hits)) in files.into_iter().enumerate() {
        if i > 0 {
            let _ = out.write_char('\n');
        }
        let _ = write!(out, "{}\n{}\t{}", best.path, best.line, best.content);
        if hits.len() > 1 {
            let _ = out.write_str("\n[also lines: ");
            for (j, hit) in hits.iter().filter(|a| a.line != best.line).enumerate() {
                if j > 0 {
                    let _ = out.write_char(',');
                }
                let _ = write!(out, "{}", hit.line);
            }
            let _ = out.write_char(']');
        }
    }
}

fn rank_prefix<'a>(ranked: &mut Vec<&'a Anchor<'a>>, prefix: &'a [Anchor<'a>]) {
    ranked.clear();
    ranked.extend(prefix.iter());
    ranked.sort_unstable_by(|a, b| anchor_priority(a, b));
}

/// `compactAnchorContent`: trimmed, whitespace runs one space, cut at 400 UTF-16 units with an ellipsis.
fn compact_anchor_content(content: &str) -> String {
    let mut normalized = String::new();
    let mut in_space = false;
    for ch in mixdog_js::js_trim(content).chars() {
        if mixdog_js::is_js_space(ch) {
            if !in_space {
                normalized.push(' ');
            }
            in_space = true;
        } else {
            normalized.push(ch);
            in_space = false;
        }
    }
    if utf16_len(&normalized) <= COMPACT_ANCHOR_CONTENT_MAX {
        normalized
    } else {
        format!("{}…", mixdog_js::slice_utf16(&normalized, COMPACT_ANCHOR_CONTENT_MAX - 1))
    }
}

/// `renderFocusedContext`: at least three clusters raw, more while their text fits the budget; the other anchors as
/// `path:line:content [lines a-b]` under `# Additional matches`. Written to `out`: the text, or its length alone.
/// `ordered` is in [`anchor_priority`] order; `blocks` is scratch space.
fn write_focused<'a>(
    out: &mut impl std::fmt::Write,
    blocks: &mut Vec<Block<'a>>,
    ordered: &[&'a Anchor<'a>],
    sources: &'a SourceCache,
    span: Span,
    budget: usize,
    notice: &str,
) {
    blocks_for(blocks, ordered, sources, span, true);
    let mut raw = 0usize;
    let mut raw_length = 0usize;
    for block in blocks.iter() {
        let mut length = utf16_len(block.path) + 32;
        let mut n = block.start;
        block.each(|line| {
            length += utf16_len(line) + n.checked_ilog10().unwrap_or(0) as usize + 3;
            n += 1;
        });
        if raw >= FOCUSED_RAW_BLOCKS && raw_length + length > budget {
            break;
        }
        raw += 1;
        raw_length += length;
    }
    let raw = &blocks[..raw];
    let covered = |a: &Anchor<'_>| raw.iter().any(|b| a.path == b.path && a.line >= b.start && a.line <= b.end);
    write_blocks(out, raw);
    let mut compact = ordered.iter().copied().filter(|a| !covered(a)).peekable();
    if compact.peek().is_none() {
        let _ = out.write_str(notice);
        return;
    }
    let _ = out.write_str("\n# Additional matches");
    for a in compact {
        let _ = write!(out, "\n{}:{}:{} [lines {}-{}]", a.path, a.line, a.compact(), a.line.saturating_sub(span.before).max(1), a.line + span.after);
    }
    // `anchorOverflowSummary`.
    let _ = match notice.strip_suffix(']') {
        Some(head) if !notice.is_empty() => write!(out, "{head}; {} source spans, rest as path:line anchors]", raw.len()),
        _ => write!(out, "\n[{} of {} shown; rest as path:line anchors]", raw.len(), ordered.len()),
    };
}

fn render_focused<'a>(blocks: &mut Vec<Block<'a>>, ordered: &[&'a Anchor<'a>], sources: &'a SourceCache, span: Span, budget: usize, notice: &str) -> String {
    let mut text = String::new();
    write_focused(&mut text, blocks, ordered, sources, span, budget, notice);
    text
}

/// The UTF-16 length of [`render_focused`]'s text, without the text.
fn focused_length<'a>(blocks: &mut Vec<Block<'a>>, ordered: &[&'a Anchor<'a>], sources: &'a SourceCache, span: Span, budget: usize, notice: &str) -> usize {
    let mut length = Utf16Length(0);
    write_focused(&mut length, blocks, ordered, sources, span, budget, notice);
    length.0
}

/// `fitContextToBudget`: `selected` stays in file order so dropping anchors always drops a file-order suffix and the
/// paging cursor points at the first match not shown. Within the kept prefix, blocks are prioritized by branch rarity.
#[allow(clippy::too_many_arguments)]
fn fit(
    selected: Vec<Anchor<'_>>,
    sources: &SourceCache,
    span: Span,
    explicit: bool,
    budget: usize,
    mut notice: String,
    total: usize,
    known: bool,
    offset: usize,
    prefix: bool,
) -> Expanded {
    let selected_len = selected.len();
    let mut shown = selected_len;
    let mut ranked = Vec::with_capacity(shown);
    rank_prefix(&mut ranked, &selected[..shown]);
    let mut blocks = Vec::new();
    blocks_for(&mut blocks, &ranked, sources, span, false);
    if explicit || blocks.len() <= 2 {
        let mut length = Utf16Length(utf16_len(&notice));
        write_blocks(&mut length, &blocks);
        if length.0 <= budget {
            let mut text = String::new();
            write_blocks(&mut text, &blocks);
            text.push_str(&notice);
            return Expanded { text, trimmed_to: None };
        }
    }
    let mut focused = if explicit { span } else { Span { before: span.before.min(FOCUSED_BEFORE), after: span.after.min(FOCUSED_AFTER) } };
    // Each pass below decides on the length of the text alone; the text is built once, for the layout that is kept.
    let mut length = focused_length(&mut blocks, &ranked, sources, focused, budget, &notice);
    while length > budget && (focused.before > 0 || focused.after > 0) {
        // `shrinkSpan`: the wider side gives first.
        focused = if focused.after > focused.before {
            Span { before: focused.before, after: focused.after - 1 }
        } else {
            Span { before: focused.before.saturating_sub(1), after: focused.after }
        };
        length = focused_length(&mut blocks, &ranked, sources, focused, budget, &notice);
    }
    // A prefix page keeps every anchor it was given: the caller shrinks the page instead of dropping anchors here.
    if !prefix && length > budget {
        shown = fit_prefix(shown, total, known, offset, &mut notice, |n, notice| {
            if n == selected_len {
                return false;
            }
            rank_prefix(&mut ranked, &selected[..n]);
            focused_length(&mut blocks, &ranked, sources, focused, budget, notice) <= budget
        });
        rank_prefix(&mut ranked, &selected[..shown]);
    }
    Expanded { text: render_focused(&mut blocks, &ranked, sources, focused, budget, &notice), trimmed_to: (shown < selected_len).then_some(shown) }
}

fn fit_prefix(count: usize, total: usize, known: bool, offset: usize, notice: &mut String, mut fits: impl FnMut(usize, &str) -> bool) -> usize {
    if count <= 1 || fits(count, notice) {
        return count;
    }
    let mut update = |n| {
        notice.clear();
        write_paging_notice(notice, n, total, known, total.saturating_sub(offset + n), offset, offset + n);
        fits(n, notice)
    };
    let (mut lo, mut hi) = (1, count);
    while lo + 1 < hi {
        let mid = lo + (hi - lo) / 2;
        if update(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    notice.clear();
    write_paging_notice(notice, lo, total, known, total.saturating_sub(offset + lo), offset, offset + lo);
    lo
}
