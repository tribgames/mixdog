//! Usage queries: identifier references, AST call sites (callers, transitive callers) and
//! callees. Calls come from the parse tree only; a file without call data contributes none.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use mixdog_graph::calls::CallInfo;
use rayon::prelude::*;
use regex::Regex;

use super::exports::exposing_files;
use super::graph::{Graph, Node, Source};
use super::hits::{Hit, callee_declaration, find_declaration_hits, find_hits, find_hits_in_file, leaf_of, occurrences_in};
use super::outline::{ancestors, display_path, impl_members, matching_path, owner_type, parent_index};
use super::symbols::{CompactCall, ENCLOSING_NONE, ENCLOSING_OVERFLOW};
use super::util::{head_chars, identifier_occurrences, name_cmp};

const CONTAINER_KINDS: [&str; 10] = ["module", "namespace", "package", "class", "struct", "interface", "trait", "enum", "protocol", "impl"];
const FUNCTION_LIKE_KINDS: [&str; 3] = ["function", "method", "constructor"];

#[derive(Clone, Copy, Default)]
pub(super) struct Scope<'a> {
    pub file_rel: Option<&'a str>,
    pub prefix: Option<&'a str>,
}

impl Scope<'_> {
    pub fn contains(&self, rel: &str) -> bool {
        if let Some(file) = self.file_rel {
            return rel == file;
        }
        if let Some(prefix) = self.prefix {
            return rel == prefix.trim_end_matches('/') || rel.starts_with(prefix);
        }
        true
    }
}

impl<'a> Scope<'a> {
    /// The scope callers are searched in: `file_rel` only names where the symbol is declared.
    pub fn for_callers(self) -> Scope<'a> {
        Scope { file_rel: None, prefix: self.prefix }
    }
}

/// Exact identifier-occurrence count and sorted unique matching files for `symbol` in the files
/// that reach `rel`'s declaration of it (its importers and re-export forwarders), answered purely
/// from index-time `TokenCounts` with zero disk reads or tree-sitter parses.
pub(super) fn importer_reference_counts(graph: &Graph, rel: &str, symbol: &str) -> (usize, Vec<String>) {
    let targets = exposing_files(graph, &[rel.to_string()], symbol);
    let self_idx = graph.node_index(rel).map(|i| i as u32);
    let mut candidates: HashMap<u32, Vec<&str>> = HashMap::new();
    let mut token_ids: HashMap<&str, Option<u32>> = HashMap::new();
    for (target_rel, exposed) in &targets {
        for name in exposed {
            token_ids.entry(name.as_str()).or_insert_with(|| graph.token_id(name));
        }
        if let Some(t_idx) = graph.node_index(target_rel).map(|i| i as u32)
            && Some(t_idx) != self_idx
        {
            candidates.entry(t_idx).or_default().extend(exposed.iter().map(String::as_str));
        }
        for &imp_idx in graph.dependent_indices(target_rel) {
            if Some(imp_idx) != self_idx {
                candidates.entry(imp_idx).or_default().extend(exposed.iter().map(String::as_str));
            }
        }
    }
    let mut ordered: Vec<(u32, Vec<&str>)> = candidates.into_iter().collect();
    ordered.sort_unstable_by_key(|(idx, _)| *idx);
    let mut total = 0usize;
    let mut files: Vec<String> = Vec::new();
    for (idx, mut names) in ordered {
        let node = &graph.nodes[idx as usize];
        if node.scan_lang.is_none() {
            continue;
        }
        names.sort_unstable();
        names.dedup();
        let mut node_hits = 0usize;
        if node.tokens.is_empty() && node.parse_error.is_empty() && node.fingerprint.is_some_and(|(sz, _)| sz > 0) {
            // Fallback only for non-empty files whose grammar had no outline rules (`tokens` empty).
            let source = node.read();
            for name in names {
                node_hits += occurrences_in(&source, node.scan_lang, name).len();
            }
        } else {
            for name in names {
                if let Some(id) = token_ids.get(name).copied().flatten() {
                    node_hits += node.ident_count_by_id(id) as usize;
                }
            }
        }
        if node_hits > 0 {
            total += node_hits;
            files.push(node.rel.clone());
        }
    }
    files.sort();
    files.dedup();
    (total, files)
}

/// Optional `REFERENCE_HIT_CAP` override: a positive finite number sets the scan cap on
/// filtered references; unset, 0, or non-numeric leaves the default cap (`limit.max(2000)`).
fn reference_hit_cap(raw: Option<&str>) -> Option<usize> {
    let number = raw.map(mixdog_js::string_to_number)?;
    if !number.is_finite() || number <= 0.0 {
        return None;
    }
    Some(number.ceil().max(1.0) as usize)
}

fn to_byte_column(line: &str, char_col: u32) -> u32 {
    if char_col < 1 {
        return char_col;
    }
    let prefix: String = line.chars().take(char_col as usize - 1).collect();
    prefix.len() as u32 + 1
}

/// Innermost symbol around a position, preferring one that owns a body.
fn enclosing_symbol(node: &Node, line: u32, col: Option<u32>) -> Option<usize> {
    let mut candidates: Vec<usize> = node
        .symbols
        .iter()
        .enumerate()
        .filter(|(_, s)| {
            if s.start_line > line || s.end_line < line {
                return false;
            }
            if let Some(col) = col {
                if s.start_line == line && col < s.start_col {
                    return false;
                }
                if s.end_line == line && col > s.end_col {
                    return false;
                }
            }
            true
        })
        .map(|(i, _)| i)
        .collect();
    candidates.sort_by(|a, b| {
        let (a, b) = (node.symbols.get(*a), node.symbols.get(*b));
        b.start_line.cmp(&a.start_line).then(b.start_col.cmp(&a.start_col))
    });
    candidates.iter().copied().find(|i| FUNCTION_LIKE_KINDS.contains(&node.symbols.get(*i).kind.to_lowercase().as_str())).or(candidates.first().copied())
}

fn position_path(graph: &Graph, node: &Node, parents: &OnceCell<Vec<Option<usize>>>, line: u32, col: Option<u32>) -> String {
    match enclosing_symbol(node, line, col) {
        Some(i) => display_path(graph, node, parents.get_or_init(|| parent_index(&node.symbols)), i),
        None => String::new(),
    }
}

static DECLARES_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:function|class|interface|type|enum|record|struct|union|namespace|module|package|trait|impl|object|const|let|var|val|typedef|def|fn|fun)\s+$",
    )
    .expect("static pattern")
});
static GO_FUNC_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bfunc(?:\s*\([^)]*\))?\s+$").expect("static pattern"));
static IMPORT_KW_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bimport\b").expect("static pattern"));

/// How a mention reads: declaration, import, call or a plain reference.
fn reference_kind(line: &str, symbol: &str, lang: &str) -> &'static str {
    let spots = identifier_occurrences(line, symbol, Some(lang));
    if spots.iter().any(|s| {
        let before = &line[..*s];
        DECLARES_RE.is_match(before) || GO_FUNC_RE.is_match(before)
    }) {
        return "declaration";
    }
    if let Some(m) = IMPORT_KW_RE.find(line)
        && spots.iter().any(|s| *s >= m.end())
    {
        return "import";
    }
    if spots.iter().any(|s| line[s + symbol.len()..].trim_start().starts_with('(')) {
        return "call";
    }
    "reference"
}

struct Entry {
    file: String,
    line: u32,
    col: u32,
    kind: &'static str,
    caller: String,
    owner: String,
    line_text: String,
}

/// Declarations weighed as the possible encloser of a call or as a root of a queried type, across every query of the
/// process.
#[cfg(test)]
pub(super) static CONTAINMENT_CHECKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The innermost of `candidates`, the declarations named by a call's `in_symbol` in declaration order, that covers `line`.
fn innermost_covering(node: &Node, candidates: impl IntoIterator<Item = usize>, line: u32) -> Option<usize> {
    let mut innermost: Option<usize> = None;
    for i in candidates {
        #[cfg(test)]
        CONTAINMENT_CHECKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let s = node.symbols.get(i);
        if s.start_line <= line && s.end_line >= line && innermost.is_none_or(|b| s.start_line > node.symbols.get(b).start_line) {
            innermost = Some(i);
        }
    }
    innermost
}

fn call_caller_path(graph: &Graph, node: &Node, parents: &OnceCell<Vec<Option<usize>>>, call: &CallInfo) -> String {
    let named = node.symbols.iter().enumerate().filter(|(_, s)| s.name == call.in_symbol).map(|(i, _)| i);
    match (!call.in_symbol.is_empty()).then(|| innermost_covering(node, named, call.line)).flatten() {
        Some(i) => display_path(graph, node, parents.get_or_init(|| parent_index(&node.symbols)), i),
        None => call.in_symbol.clone(),
    }
}

/// Resolves the caller symbol path for a [`CompactCall`] in O(depth) from stored symbol indices;
/// falls back to full call extraction only on `ENCLOSING_OVERFLOW` (>= 65,534 symbols in one file).
fn compact_caller_path(
    graph: &Graph,
    node: &Node,
    parents: &OnceCell<Vec<Option<usize>>>,
    call: CompactCall,
    overflow: &mut Option<Option<std::sync::Arc<Vec<CallInfo>>>>,
    source: Option<&Source>,
) -> String {
    match call.enclosing_sym {
        ENCLOSING_NONE => String::new(),
        ENCLOSING_OVERFLOW => {
            let calls = overflow.get_or_insert_with(|| match source {
                Some(src) => node.calls_from_verified(src),
                None => node.calls(),
            });
            calls
                .as_ref()
                .and_then(|cs| cs.iter().find(|c| c.line == call.line && c.col == call.col))
                .map(|c| call_caller_path(graph, node, parents, c))
                .unwrap_or_default()
        }
        idx => display_path(graph, node, parents.get_or_init(|| parent_index(&node.symbols)), usize::from(idx)),
    }
}

fn sort_entries(entries: &mut [Entry], by_caller: bool) {
    entries.sort_by(|a, b| {
        name_cmp(&a.file, &b.file)
            .then_with(|| if by_caller { name_cmp(&a.caller, &b.caller) } else { std::cmp::Ordering::Equal })
            .then(a.line.cmp(&b.line))
            .then(a.col.cmp(&b.col))
    });
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct RefScanStats {
    pub files_read: usize,
    pub entries_built: usize,
}

#[cfg(test)]
#[derive(Default)]
struct RefScanCounters {
    files_read: std::sync::atomic::AtomicUsize,
    entries_built: std::sync::atomic::AtomicUsize,
}

/// Exact upper bound on reference + call entries `node` can produce for `(symbol, tok_id)` from
/// index-time metadata alone, or `None` when the file has no token table.
fn max_possible_hits(node: &Node, tok_id: Option<u32>) -> Option<usize> {
    if node.tokens.is_empty() {
        return None;
    }
    let Some(id) = tok_id else {
        return Some(0);
    };
    let calls = node.compact_calls().map_or(0, |c| c.for_callee(id).count());
    let idents = if node.scan_lang.is_some() { node.ident_count_by_id(id) as usize } else { 0 };
    Some(calls.saturating_add(idents))
}

/// Counts filtered call and reference hits in `node`, stopping at `max_count`, without building
/// `Entry` structs, computing enclosing owner paths, or allocating per-hit strings.
fn count_references_in_node(node: &Node, symbol: &str, tok_id: Option<u32>, max_count: usize, #[cfg(test)] counters: Option<&RefScanCounters>) -> usize {
    #[cfg(test)]
    if let Some(c) = counters {
        c.files_read.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    if max_count == 0 {
        return 0;
    }
    let source = node.read();
    let lines = source.lines();
    let mut count = 0usize;
    let mut call_positions: HashSet<(u32, u32)> = HashSet::new();
    let readable = !(source.text().is_empty() && node.fingerprint.is_some_and(|(sz, _)| sz > 0));
    if readable && let (Some(compact), Some(cid)) = (node.compact_calls(), tok_id) {
        for call in compact.for_callee(cid) {
            call_positions.insert((call.line, call.col + 1));
            count += 1;
            if count >= max_count {
                return count;
            }
        }
    }
    let has_idents = node.scan_lang.is_some() && (node.tokens.is_empty() || tok_id.is_some_and(|id| node.ident_count_by_id(id) > 0));
    if has_idents {
        let spots = occurrences_in(&source, node.scan_lang, symbol);
        for (line, col) in spots {
            if call_positions.contains(&(line, col)) {
                continue;
            }
            let raw = lines.get(line as usize - 1).map_or("", |s| s.as_str());
            let text = raw.trim();
            if text.is_empty() || reference_kind(text, symbol, node.lang) != "reference" {
                continue;
            }
            count += 1;
            if count >= max_count {
                return count;
            }
        }
    }
    count
}

#[derive(Clone, Copy)]
enum RawRefHit {
    Call(CompactCall),
    Ref { line: u32, col: u32 },
}

impl RawRefHit {
    fn pos(self) -> (u32, u32) {
        match self {
            Self::Call(c) => (c.line, c.col + 1),
            Self::Ref { line, col } => (line, col),
        }
    }
}

/// Scans `node` for call and reference hits, materializing full [`Entry`] structs (with owner
/// paths and line text) ONLY for hits in `skip..skip + take` (clamped to `max_count`), and
/// returning `(materialized_entries, total_hits_up_to_max_count)`.
fn scan_node_page(
    graph: &Graph,
    node: &Node,
    symbol: &str,
    tok_id: Option<u32>,
    skip: usize,
    take: usize,
    max_count: usize,
    #[cfg(test)] counters: Option<&RefScanCounters>,
) -> (Vec<Entry>, usize) {
    if take == 0 {
        return (
            Vec::new(),
            count_references_in_node(
                node,
                symbol,
                tok_id,
                max_count,
                #[cfg(test)]
                counters,
            ),
        );
    }
    #[cfg(test)]
    if let Some(c) = counters {
        c.files_read.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    let source = node.read();
    let lines = source.lines();
    let mut raw_hits: Vec<RawRefHit> = Vec::new();
    let mut call_positions: HashSet<(u32, u32)> = HashSet::new();
    let readable = !(source.text().is_empty() && node.fingerprint.is_some_and(|(sz, _)| sz > 0));
    let mut has_calls = false;
    if readable && let (Some(compact), Some(cid)) = (node.compact_calls(), tok_id) {
        for call in compact.for_callee(cid) {
            has_calls = true;
            call_positions.insert((call.line, call.col + 1));
            raw_hits.push(RawRefHit::Call(call));
        }
    }
    let has_idents = node.scan_lang.is_some() && (node.tokens.is_empty() || tok_id.is_some_and(|id| node.ident_count_by_id(id) > 0));
    if has_idents {
        let spots = occurrences_in(&source, node.scan_lang, symbol);
        for (line, col) in spots {
            if call_positions.contains(&(line, col)) {
                continue;
            }
            let raw = lines.get(line as usize - 1).map_or("", |s| s.as_str());
            let text = raw.trim();
            if text.is_empty() || reference_kind(text, symbol, node.lang) != "reference" {
                continue;
            }
            raw_hits.push(RawRefHit::Ref { line, col });
            // When there are no call entries, `occurrences_in` is already sorted ascending by
            // `(line, col)`, so stopping at `max_count` preserves exact prefix order.
            if !has_calls && raw_hits.len() >= max_count {
                break;
            }
        }
    }
    if has_calls {
        raw_hits.sort_by_key(|h| h.pos());
    }
    let total = raw_hits.len();
    let usable = total.min(max_count);
    let slice_start = skip.min(usable);
    let slice_end = slice_start.saturating_add(take).min(usable);
    if slice_start >= slice_end {
        return (Vec::new(), total);
    }

    let parents: OnceCell<Vec<Option<usize>>> = OnceCell::new();
    let mut overflow = None;
    let mut node_entries: Vec<Entry> = Vec::with_capacity(slice_end - slice_start);
    for &hit in &raw_hits[slice_start..slice_end] {
        match hit {
            RawRefHit::Call(call) => {
                let caller = compact_caller_path(graph, node, &parents, call, &mut overflow, Some(&source));
                let col = call.col + 1;
                node_entries.push(Entry {
                    file: node.rel.clone(),
                    line: call.line,
                    col,
                    kind: "call",
                    owner: caller.clone(),
                    caller,
                    line_text: lines.get(call.line as usize - 1).map_or("", |s| s.trim()).to_string(),
                });
            }
            RawRefHit::Ref { line, col } => {
                let raw = lines.get(line as usize - 1).map_or("", |s| s.as_str());
                node_entries.push(Entry {
                    file: node.rel.clone(),
                    line,
                    col,
                    kind: "reference",
                    caller: String::new(),
                    owner: position_path(graph, node, &parents, line, Some(to_byte_column(raw, col))),
                    line_text: raw.trim().to_string(),
                });
            }
        }
    }
    #[cfg(test)]
    if let Some(c) = counters {
        c.entries_built.fetch_add(node_entries.len(), std::sync::atomic::Ordering::Relaxed);
    }
    (node_entries, total)
}

/// Call sites and plain identifier usages of a symbol, one row each.
pub(super) fn format_references(graph: &Graph, symbol: &str, language: Option<&str>, scope: Scope<'_>, limit: usize, page: usize) -> String {
    format_references_impl(
        graph,
        symbol,
        language,
        scope,
        limit,
        page,
        #[cfg(test)]
        None,
    )
}

#[cfg(test)]
pub(super) fn format_references_with_stats(
    graph: &Graph,
    symbol: &str,
    language: Option<&str>,
    scope: Scope<'_>,
    limit: usize,
    page: usize,
) -> (String, RefScanStats) {
    let counters = RefScanCounters::default();
    let out = format_references_impl(graph, symbol, language, scope, limit, page, Some(&counters));
    let stats = RefScanStats {
        files_read: counters.files_read.load(std::sync::atomic::Ordering::Relaxed),
        entries_built: counters.entries_built.load(std::sync::atomic::Ordering::Relaxed),
    };
    (out, stats)
}

fn format_references_impl(
    graph: &Graph,
    symbol: &str,
    language: Option<&str>,
    scope: Scope<'_>,
    limit: usize,
    page: usize,
    #[cfg(test)] counters: Option<&RefScanCounters>,
) -> String {
    let limit = limit.max(1);
    let page = page.max(1);
    let scan_cap = reference_hit_cap(std::env::var("REFERENCE_HIT_CAP").ok().as_deref()).unwrap_or_else(|| limit.max(2000));
    let start = (page - 1).saturating_mul(limit);
    let end = if start >= scan_cap { 0 } else { start.saturating_add(limit).min(scan_cap) };
    let tok_id = graph.token_id(symbol);
    let candidates: Vec<&Node> = graph.token_candidates(symbol, language).filter(|n| scope.contains(&n.rel)).collect();
    let forced_mismatches = super::graph::has_forced_mismatches();
    let parallel_ok = candidates.len() > 1 && !forced_mismatches;
    let max_batch = rayon::current_num_threads().clamp(1, 16);
    let candidates_sorted = candidates.windows(2).all(|w| name_cmp(&w[0].rel, &w[1].rel) != std::cmp::Ordering::Greater);

    let mut page_entries: Vec<Entry> = Vec::new();
    let mut total: usize = 0;
    let mut scan_capped = false;
    let mut cursor: usize = 0;

    if candidates_sorted {
        while cursor < candidates.len() && !scan_capped {
            if !forced_mismatches && max_possible_hits(candidates[cursor], tok_id) == Some(0) {
                cursor += 1;
                continue;
            }
            let remaining_to_cap = scan_cap - total;
            let need_for_cap = remaining_to_cap + 1;

            if total >= end {
                // Already collected the requested page (or page starts past scan_cap): count only
                // in adaptive batches that cannot overshoot `scan_cap`.
                let mut batch_end = cursor + 1;
                if parallel_ok && let Some(mut cum_ub) = max_possible_hits(candidates[cursor], tok_id) {
                    while batch_end < candidates.len() && (batch_end - cursor) < max_batch && cum_ub < remaining_to_cap {
                        match max_possible_hits(candidates[batch_end], tok_id) {
                            Some(0) => batch_end += 1,
                            Some(ub) => {
                                cum_ub = cum_ub.saturating_add(ub);
                                batch_end += 1;
                            }
                            None => break,
                        }
                    }
                }
                let batch = &candidates[cursor..batch_end];
                let counts: Vec<usize> = if batch.len() > 1 {
                    batch
                        .par_iter()
                        .map(|node| {
                            if max_possible_hits(node, tok_id) == Some(0) {
                                0
                            } else {
                                count_references_in_node(
                                    node,
                                    symbol,
                                    tok_id,
                                    need_for_cap,
                                    #[cfg(test)]
                                    counters,
                                )
                            }
                        })
                        .collect()
                } else {
                    vec![count_references_in_node(
                        batch[0],
                        symbol,
                        tok_id,
                        need_for_cap,
                        #[cfg(test)]
                        counters,
                    )]
                };
                for c in counts {
                    if total + c > scan_cap {
                        total = scan_cap;
                        scan_capped = true;
                        break;
                    }
                    total += c;
                }
                cursor = batch_end;
                continue;
            }

            if total < start
                && let Some(first_ub) = max_possible_hits(candidates[cursor], tok_id)
                && total.saturating_add(first_ub) <= start
            {
                // Entire batch is guaranteed strictly before `start`: count only.
                let mut batch_end = cursor + 1;
                let mut cum_ub = first_ub;
                if parallel_ok {
                    while batch_end < candidates.len() && (batch_end - cursor) < max_batch && cum_ub < remaining_to_cap {
                        match max_possible_hits(candidates[batch_end], tok_id) {
                            Some(0) => batch_end += 1,
                            Some(ub) if total.saturating_add(cum_ub).saturating_add(ub) <= start => {
                                cum_ub = cum_ub.saturating_add(ub);
                                batch_end += 1;
                            }
                            _ => break,
                        }
                    }
                }
                let batch = &candidates[cursor..batch_end];
                let counts: Vec<usize> = if batch.len() > 1 {
                    batch
                        .par_iter()
                        .map(|node| {
                            if max_possible_hits(node, tok_id) == Some(0) {
                                0
                            } else {
                                count_references_in_node(
                                    node,
                                    symbol,
                                    tok_id,
                                    need_for_cap,
                                    #[cfg(test)]
                                    counters,
                                )
                            }
                        })
                        .collect()
                } else {
                    vec![count_references_in_node(
                        batch[0],
                        symbol,
                        tok_id,
                        need_for_cap,
                        #[cfg(test)]
                        counters,
                    )]
                };
                for (&node, c) in batch.iter().zip(counts) {
                    if total + c > start {
                        // Rare case where lexical `occurrences_in` exceeds AST `ident_count_by_id`:
                        // re-scan this node with exact page windowing so no entries are dropped.
                        let skip = start.saturating_sub(total);
                        let take = end.saturating_sub(total.max(start));
                        let remaining = scan_cap - total;
                        let (got, exact_c) = scan_node_page(
                            graph,
                            node,
                            symbol,
                            tok_id,
                            skip,
                            take,
                            remaining + 1,
                            #[cfg(test)]
                            counters,
                        );
                        page_entries.extend(got);
                        if total + exact_c > scan_cap {
                            total = scan_cap;
                            scan_capped = true;
                            break;
                        }
                        total += exact_c;
                    } else if total + c > scan_cap {
                        total = scan_cap;
                        scan_capped = true;
                        break;
                    } else {
                        total += c;
                    }
                }
                cursor = batch_end;
                continue;
            }

            if total >= start
                && let Some(first_ub) = max_possible_hits(candidates[cursor], tok_id)
                && total.saturating_add(first_ub) <= end
                && first_ub < remaining_to_cap
            {
                // Entire batch falls inside `[start..end]` and strictly under `scan_cap`.
                let mut batch_end = cursor + 1;
                let mut cum_ub = first_ub;
                if parallel_ok {
                    while batch_end < candidates.len() && (batch_end - cursor) < max_batch && cum_ub < remaining_to_cap {
                        match max_possible_hits(candidates[batch_end], tok_id) {
                            Some(0) => batch_end += 1,
                            Some(ub) if total.saturating_add(cum_ub).saturating_add(ub) <= end => {
                                cum_ub = cum_ub.saturating_add(ub);
                                batch_end += 1;
                            }
                            _ => break,
                        }
                    }
                }
                let batch = &candidates[cursor..batch_end];
                let results: Vec<(Vec<Entry>, usize)> = if batch.len() > 1 {
                    batch
                        .par_iter()
                        .map(|node| {
                            if max_possible_hits(node, tok_id) == Some(0) {
                                (Vec::new(), 0)
                            } else {
                                scan_node_page(
                                    graph,
                                    node,
                                    symbol,
                                    tok_id,
                                    0,
                                    end - total,
                                    need_for_cap,
                                    #[cfg(test)]
                                    counters,
                                )
                            }
                        })
                        .collect()
                } else {
                    vec![scan_node_page(
                        graph,
                        batch[0],
                        symbol,
                        tok_id,
                        0,
                        end - total,
                        need_for_cap,
                        #[cfg(test)]
                        counters,
                    )]
                };
                for (got, c) in results {
                    let room_page = end.saturating_sub(total);
                    let room_cap = scan_cap - total;
                    if room_page > 0 {
                        page_entries.extend(got.into_iter().take(room_page));
                    }
                    if c > room_cap {
                        total = scan_cap;
                        scan_capped = true;
                        break;
                    }
                    total += c;
                }
                cursor = batch_end;
                continue;
            }

            // Single file overlapping `start`, `end`, or `scan_cap`: materialize only the exact
            // slice falling in `[start..end]` and stop scanning past `scan_cap + 1`.
            let skip = start.saturating_sub(total);
            let take = end.saturating_sub(total.max(start));
            let (got, c) = scan_node_page(
                graph,
                candidates[cursor],
                symbol,
                tok_id,
                skip,
                take,
                need_for_cap,
                #[cfg(test)]
                counters,
            );
            page_entries.extend(got);
            if total + c > scan_cap {
                total = scan_cap;
                scan_capped = true;
            } else {
                total += c;
            }
            cursor += 1;
        }
    } else {
        // Mixed-case filenames where `PathBuf` order differs from `name_cmp`: preserve exact
        // `scan_cap` candidate order while reading 0 files past `scan_cap` and retaining at most
        // `end` entries in memory.
        while cursor < candidates.len() && !scan_capped {
            if !forced_mismatches && max_possible_hits(candidates[cursor], tok_id) == Some(0) {
                cursor += 1;
                continue;
            }
            let remaining_to_cap = scan_cap - total;
            let need_for_cap = remaining_to_cap + 1;
            let mut batch_end = cursor + 1;
            if parallel_ok && let Some(mut cum_ub) = max_possible_hits(candidates[cursor], tok_id) {
                while batch_end < candidates.len() && (batch_end - cursor) < max_batch && cum_ub < remaining_to_cap {
                    match max_possible_hits(candidates[batch_end], tok_id) {
                        Some(0) => batch_end += 1,
                        Some(ub) => {
                            cum_ub = cum_ub.saturating_add(ub);
                            batch_end += 1;
                        }
                        None => break,
                    }
                }
            }
            let cutoff_file: Option<&str> = if page_entries.len() == end && end > 0 { page_entries.last().map(|e| e.file.as_str()) } else { None };
            let batch = &candidates[cursor..batch_end];
            let per_node: Vec<(Vec<Entry>, usize)> = if batch.len() > 1 {
                batch
                    .par_iter()
                    .map(|node| {
                        if max_possible_hits(node, tok_id) == Some(0) {
                            return (Vec::new(), 0);
                        }
                        if end == 0 || cutoff_file.is_some_and(|cut| name_cmp(&node.rel, cut) == std::cmp::Ordering::Greater) {
                            (
                                Vec::new(),
                                count_references_in_node(
                                    node,
                                    symbol,
                                    tok_id,
                                    need_for_cap,
                                    #[cfg(test)]
                                    counters,
                                ),
                            )
                        } else {
                            scan_node_page(
                                graph,
                                node,
                                symbol,
                                tok_id,
                                0,
                                end.min(remaining_to_cap),
                                need_for_cap,
                                #[cfg(test)]
                                counters,
                            )
                        }
                    })
                    .collect()
            } else {
                let node = batch[0];
                if end == 0 || cutoff_file.is_some_and(|cut| name_cmp(&node.rel, cut) == std::cmp::Ordering::Greater) {
                    vec![(
                        Vec::new(),
                        count_references_in_node(
                            node,
                            symbol,
                            tok_id,
                            need_for_cap,
                            #[cfg(test)]
                            counters,
                        ),
                    )]
                } else {
                    vec![scan_node_page(
                        graph,
                        node,
                        symbol,
                        tok_id,
                        0,
                        end.min(remaining_to_cap),
                        need_for_cap,
                        #[cfg(test)]
                        counters,
                    )]
                }
            };
            for (mut got, c) in per_node {
                let room = scan_cap - total;
                if c > room {
                    got.truncate(room);
                    page_entries.extend(got);
                    total = scan_cap;
                    scan_capped = true;
                    break;
                }
                page_entries.extend(got);
                total += c;
            }
            if page_entries.len() >= end && end > 0 {
                sort_entries(&mut page_entries, false);
                page_entries.truncate(end);
            }
            cursor = batch_end;
        }
        sort_entries(&mut page_entries, false);
    }

    if total == 0 {
        return "(no references)".to_string();
    }
    if start >= total {
        let suffix = if scan_capped { "+" } else { "" };
        return format!("(references page {page} is past the end; total {total}{suffix} references, last page is {})", total.div_ceil(limit));
    }
    let end = start.saturating_add(limit).min(total);
    let page_slice: &[Entry] = if candidates_sorted { &page_entries[..end - start] } else { &page_entries[start..end] };
    let mut rows: Vec<String> = Vec::new();
    if page > 1 {
        let suffix = if scan_capped { "+" } else { "" };
        rows.push(format!("# references page {page}, items {}-{end} of {total}{suffix}", start + 1));
    }
    rows.extend(page_slice.iter().map(|e| {
        let owner = if e.owner.is_empty() { String::new() } else { format!("\towner={}", e.owner) };
        format!("{}:{}:{}\t{}{owner}\t{}", e.file, e.line, e.col, e.kind, head_chars(&e.line_text, 80))
    }));
    let remaining = total - end;
    if scan_capped {
        if remaining > 0 {
            rows.push(format!("... +{remaining}+ more references (mentions capped at {scan_cap}; narrow files or pass page:{})", page + 1));
        } else {
            rows.push(format!("... more references omitted (mentions capped at {scan_cap}; narrow files)"));
        }
    } else if remaining > 0 {
        rows.push(format!("... +{remaining} more references (pass page:{} to continue)", page + 1));
    }
    rows.join("\n")
}

fn rels_from_pool(pool: &[Hit]) -> Vec<String> {
    let declaring: Vec<&Hit> = pool.iter().filter(|h| h.declaration_like).collect();
    let chosen: Vec<&Hit> = if declaring.is_empty() { pool.iter().take(1).collect() } else { declaring };
    let mut rels: Vec<String> = Vec::new();
    for h in chosen {
        if !rels.contains(&h.rel) {
            rels.push(h.rel.clone());
        }
    }
    rels
}

/// Files that declare `symbol`: the anchors of the caller rule.
pub(super) fn caller_target_rels(graph: &Graph, symbol: &str, language: Option<&str>, scope: Scope<'_>) -> Vec<String> {
    if let Some(file_rel) = scope.file_rel {
        let scoped = find_hits_in_file(graph, file_rel, symbol, language);
        if !scoped.is_empty() {
            return rels_from_pool(&scoped);
        }
    }
    let decls = find_declaration_hits(graph, symbol, language);
    if scope.prefix.is_some() && scope.file_rel.is_none() {
        let scoped_decls: Vec<Hit> = decls.iter().filter(|h| scope.contains(&h.rel)).cloned().collect();
        if !scoped_decls.is_empty() {
            return rels_from_pool(&scoped_decls);
        }
        let clean = symbol.trim();
        let leaf = clean.trim_matches('/').rsplit('/').next().unwrap_or("");
        let has_scoped_mention = !leaf.is_empty() && graph.token_candidates(leaf, language).any(|n| scope.contains(&n.rel));
        if has_scoped_mention {
            let hits = find_hits(graph, symbol, language);
            let scoped: Vec<Hit> = hits.into_iter().filter(|h| scope.contains(&h.rel)).collect();
            if !scoped.is_empty() {
                return rels_from_pool(&scoped);
            }
        }
    }
    if !decls.is_empty() {
        return rels_from_pool(&decls);
    }
    let hits = find_hits(graph, symbol, language);
    if hits.is_empty() {
        return Vec::new();
    }
    rels_from_pool(&hits)
}

/// The files exposing the types that the `impl` members `query` names in `target_rels` belong to, each type resolved from
/// its owner path, with their re-exports: a caller reaches such a method through the type, even when the `impl` sits in
/// a file the caller never imports. A `Type/method` query counts only the members its path names.
fn owner_type_files(graph: &Graph, target_rels: &[String], query: &str) -> HashSet<String> {
    let leaf = leaf_of(query);
    let name_path = query.trim().trim_matches('/');
    let absolute = query.trim().starts_with('/');
    let mut types: Vec<(String, &str)> = Vec::new();
    for node in target_rels.iter().filter_map(|rel| graph.node(rel)) {
        if !node.symbols.iter().any(|s| s.name == leaf && !s.owner.is_empty()) {
            continue;
        }
        let parents = parent_index(&node.symbols);
        for (i, s) in node.symbols.iter().enumerate() {
            if s.name != leaf || (name_path != leaf && matching_path(graph, node, &parents, i, name_path, absolute).is_none()) {
                continue;
            }
            if let Some(owner) = owner_type(graph, node, &parents, i) {
                let declared = (owner.node.rel.clone(), owner.node.symbols.get(owner.idx).name);
                if !types.contains(&declared) {
                    types.push(declared);
                }
            }
        }
    }
    types.into_iter().flat_map(|(rel, name)| exposing_files(graph, &[rel], name).into_keys()).collect()
}

fn caller_entries(graph: &Graph, query: &str, target_rels: &[String], language: Option<&str>, scope: Scope<'_>) -> Vec<Entry> {
    // Call sites name the callee alone, so an owner-qualified name matches them by its last segment.
    let symbol = leaf_of(query);
    if target_rels.is_empty() || symbol.is_empty() {
        return Vec::new();
    }
    let targets = exposing_files(graph, target_rels, symbol);
    let owner_files = owner_type_files(graph, target_rels, query);
    let mut active_cids: Vec<(&str, u32)> = Vec::new();
    if let Some(id) = graph.token_id(symbol)
        && !graph.calling_postings_by_id(id).is_empty()
    {
        active_cids.push((symbol, id));
    }
    for exposed in targets.values() {
        for name in exposed {
            if !active_cids.iter().any(|(n, _)| *n == name.as_str())
                && let Some(id) = graph.token_id(name)
                && !graph.calling_postings_by_id(id).is_empty()
            {
                active_cids.push((name.as_str(), id));
            }
        }
    }
    if active_cids.is_empty() {
        return Vec::new();
    }

    // Iterate ONLY nodes that actually contain a `CompactCall` targeting one of the exposed names
    // (via CSR `CallIndex`), avoiding scanning/hashing non-calling importers on every hop.
    let merged_callers: Vec<u32>;
    let calling_indices: &[u32] = if active_cids.len() == 1 {
        graph.calling_postings_by_id(active_cids[0].1)
    } else {
        let mut all: Vec<u32> = Vec::new();
        for &(_, cid) in &active_cids {
            all.extend_from_slice(graph.calling_postings_by_id(cid));
        }
        all.sort_unstable();
        all.dedup();
        merged_callers = all;
        &merged_callers
    };

    let mut entries: Vec<Entry> = Vec::new();
    let mut matched_names: Vec<&str> = Vec::new();
    for &idx in calling_indices {
        let node = &graph.nodes[idx as usize];
        if language.is_some_and(|l| node.lang != l) || !scope.contains(&node.rel) {
            continue;
        }
        let Some(compact) = node.compact_calls() else {
            continue;
        };
        matched_names.clear();
        let mut declares_target = false;
        let mut imports_target = false;
        if let Some(exposed) = targets.get(&node.rel) {
            declares_target = true;
            matched_names.extend(exposed.iter().map(String::as_str));
        }
        for imp in &node.resolved_imports {
            if let Some(exposed) = targets.get(imp) {
                imports_target = true;
                matched_names.extend(exposed.iter().map(String::as_str));
            }
        }
        if owner_files.contains(&node.rel) || node.resolved_imports.iter().any(|imp| owner_files.contains(imp)) {
            imports_target = true;
            matched_names.push(symbol);
        }
        if node.resolved_imports.is_empty() && !node.raw_imports.is_empty() {
            matched_names.push(symbol);
        }
        if matched_names.is_empty() {
            continue;
        }
        matched_names.sort_unstable();
        matched_names.dedup();

        let parents: OnceCell<Vec<Option<usize>>> = OnceCell::new();
        let mut overflow = None;
        for &name in &matched_names {
            let Some(&(_, cid)) = active_cids.iter().find(|(n, _)| *n == name) else {
                continue;
            };
            for call in compact.for_callee(cid) {
                let rust_self_qualified = node.lang == "rust" && declares_target && call.is_rust_self_qual();
                if call.is_method() && !call.is_self_recv() && !imports_target && !rust_self_qualified {
                    continue;
                }
                let caller = compact_caller_path(graph, node, &parents, call, &mut overflow, None);
                entries.push(Entry {
                    file: node.rel.clone(),
                    line: call.line,
                    col: call.col + 1,
                    kind: "call",
                    owner: caller.clone(),
                    caller,
                    line_text: String::new(),
                });
            }
        }
    }
    sort_entries(&mut entries, true);
    entries
}

pub(super) fn format_callers(graph: &Graph, symbol: &str, language: Option<&str>, scope: Scope<'_>, limit: usize) -> String {
    let targets = caller_target_rels(graph, symbol, language, scope);
    let entries = caller_entries(graph, symbol, &targets, language, scope.for_callers());
    if entries.is_empty() {
        return "(no callers)".to_string();
    }
    let mut sources: HashMap<&str, std::sync::Arc<Source>> = HashMap::new();
    let mut rows = vec![
        "# caller-name matches (importer-restricted name matching; not binding-resolved)".to_string(),
        "# May include unrelated same-named identifiers; aliases, namespace members, and unrecognized re-export paths may be missed.".to_string(),
    ];
    rows.extend(entries.iter().take(limit).map(|e| {
        let caller = if e.caller.is_empty() { String::new() } else { format!("\tcaller={}", e.caller) };
        let line_text = if let Some(node) = graph.node(&e.file) {
            let src = sources.entry(e.file.as_str()).or_insert_with(|| node.read());
            src.lines().get(e.line.saturating_sub(1) as usize).map_or("", |s| s.trim())
        } else {
            ""
        };
        format!("{}:{}:{}\t{}{caller}\t{}", e.file, e.line, e.col, e.kind, head_chars(line_text, 80))
    }));
    if entries.len() > limit {
        rows.push(format!("... +{} more call sites", entries.len() - limit));
    }
    rows.join("\n")
}

struct Level {
    indent: usize,
    label: String,
}

fn caller_names(graph: &Graph, symbol: &str, language: Option<&str>, scope: Scope<'_>) -> (Vec<(String, String, bool)>, usize) {
    const ANON_LEAF_MAX: usize = 6;
    let targets = caller_target_rels(graph, symbol, language, scope);
    let entries = caller_entries(graph, symbol, &targets, language, scope.for_callers());
    let mut named: Vec<(String, String, bool)> = Vec::new();
    let mut anon_leaves: Vec<(&str, u32, String)> = Vec::new();
    for e in &entries {
        let loc = format!("{}:{}", e.file, e.line);
        if !e.caller.is_empty() && e.caller != symbol {
            if !named.iter().any(|(n, _, _)| *n == e.caller) {
                named.push((e.caller.clone(), loc, false));
            }
        } else if e.caller.is_empty() && !anon_leaves.iter().any(|(_, _, l)| *l == loc) {
            anon_leaves.push((e.file.as_str(), e.line, loc));
        }
    }
    // Anonymous call sites past the bound are counted, never silently dropped.
    let omitted = if anon_leaves.len() <= ANON_LEAF_MAX { 0 } else { anon_leaves.len() };
    if omitted == 0 && !anon_leaves.is_empty() {
        let mut sources: HashMap<&str, std::sync::Arc<Source>> = HashMap::new();
        for (file, line, loc) in anon_leaves {
            let line_text = if let Some(node) = graph.node(file) {
                let src = sources.entry(file).or_insert_with(|| node.read());
                src.lines().get(line.saturating_sub(1) as usize).map_or("", |s| s.trim())
            } else {
                ""
            };
            let snippet: String = line_text.split_whitespace().collect::<Vec<_>>().join(" ");
            let snippet = if snippet.is_empty() { "call".to_string() } else { snippet };
            named.push((format!("«{}»", head_chars(&snippet, 48)), loc, true));
        }
    }
    (named, omitted)
}

pub(super) struct TransitiveOptions<'a> {
    pub language: Option<&'a str>,
    pub depth: usize,
    pub page_size: usize,
    pub page: usize,
    pub scope: Scope<'a>,
}

pub(super) fn format_transitive_callers(graph: &Graph, root: &str, opts: TransitiveOptions<'_>) -> String {
    struct Walk<'g, 'o> {
        graph: &'g Graph,
        opts: &'o TransitiveOptions<'o>,
        expanded: HashSet<String>,
        collected: Vec<Level>,
    }
    impl Walk<'_, '_> {
        fn walk(&mut self, symbol: &str, level: usize) {
            if level >= self.opts.depth {
                return;
            }
            if self.expanded.contains(symbol) {
                self.collected.push(Level { indent: level + 1, label: format!("{symbol} … (callers expanded above)") });
                return;
            }
            self.expanded.insert(symbol.to_string());
            let (names, omitted) = caller_names(self.graph, symbol, self.opts.language, self.opts.scope);
            for (name, loc, leaf) in names {
                self.collected.push(Level { indent: level + 1, label: format!("{name}\t{loc}") });
                if !leaf {
                    self.walk(&name, level + 1);
                }
            }
            if omitted > 0 {
                self.collected.push(Level {
                    indent: level + 1,
                    label: format!("… {omitted} anonymous call-site name matches of {symbol} not listed here; use depth:1 to list them"),
                });
            }
        }
    }
    let mut walk = Walk { graph, opts: &opts, expanded: HashSet::new(), collected: Vec::new() };
    walk.walk(root, 0);
    let collected = walk.collected;
    if collected.is_empty() {
        return "(no callers)".to_string();
    }
    let size = opts.page_size.max(1);
    let page = opts.page.max(1);
    let total = collected.len();
    let last_page = total.div_ceil(size);
    let start = (page - 1).saturating_mul(size);
    let depth = opts.depth;
    if start >= total {
        return format!("# transitive callers of {root} (depth={depth}) — page {page} is past the end (total {total} node(s); last page is {last_page}).");
    }
    let slice = &collected[start..start.saturating_add(size).min(total)];
    let has_more = start + slice.len() < total;
    let mut lines = vec![
        format!(
            "# transitive callers of {root} (depth={depth}) — page {page}, nodes {}-{} of {total}; INDENTED children are ITS caller-name matches (importer-restricted, not binding-resolved; verify with grep/read)",
            start + 1,
            start + slice.len()
        ),
        root.to_string(),
    ];
    lines.extend(slice.iter().map(|e| format!("{}{}", "  ".repeat(e.indent), e.label)));
    lines.push(if has_more {
        format!("# NEXT — keep the same callers arguments and set page:{} for the next {size} node(s). Every node carries file:line.", page + 1)
    } else {
        "# END — end of collected caller-name matches, not a complete binding-resolved caller set. Verify with grep/read.".to_string()
    });
    lines.join("\n")
}

/// Calls made inside the declaration of `node` at `decl_line` named by `symbol` (the first so named when none starts
/// there): a function's own body, not the functions declared in it; a container's members and all they enclose, with
/// the `impl` members in the file whose owner resolves to that type. A call counts by the symbol that encloses it, never
/// by a name it shares with another declaration.
fn callee_sites(graph: &Graph, node: &Node, symbol: &str, decl_line: u32) -> Option<Vec<CallInfo>> {
    let calls = node.calls()?;
    let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
    for (i, s) in node.symbols.iter().enumerate() {
        by_name.entry(s.name).or_default().push(i);
    }
    let named = by_name.get(symbol).map_or(&[][..], Vec::as_slice);
    let Some(decl) = named.iter().copied().find(|&i| node.symbols.get(i).start_line == decl_line).or_else(|| named.first().copied()) else {
        return Some(Vec::new());
    };
    let enclosing = |call: &CallInfo| match by_name.get(call.in_symbol.as_str()) {
        Some(candidates) if !call.in_symbol.is_empty() => innermost_covering(node, candidates.iter().copied(), call.line),
        _ => None,
    };
    if !CONTAINER_KINDS.contains(&node.symbols.get(decl).kind) {
        return Some(calls.iter().filter(|c| c.in_symbol == symbol && enclosing(c) == Some(decl)).cloned().collect());
    }
    let parents = parent_index(&node.symbols);
    let mut is_root = vec![false; node.symbols.len()];
    for i in impl_members(graph, node, &parents, decl).into_iter().chain(std::iter::once(decl)) {
        is_root[i] = true;
    }
    let root = |i: &usize| {
        #[cfg(test)]
        CONTAINMENT_CHECKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        is_root[*i]
    };
    let inside: Vec<bool> = (0..node.symbols.len()).map(|i| root(&i) || ancestors(&parents, i).iter().any(root)).collect();
    let inside_names: HashSet<&str> = by_name.iter().filter(|(_, ids)| ids.iter().any(|&i| inside[i])).map(|(name, _)| *name).collect();
    Some(calls.iter().filter(|c| inside_names.contains(c.in_symbol.as_str()) && enclosing(c).is_some_and(|i| inside[i])).cloned().collect())
}

/// `decl_line` is where the declaration the query resolved to starts: a file may hold other declarations of the same name
/// under other owners.
pub(super) fn format_callees(graph: &Graph, decl_rel: &str, symbol: &str, language: Option<&str>, decl_line: u32) -> String {
    const CAP: usize = 200;
    const EXTERNAL_LIST_CAP: usize = 20;
    let Some(node) = graph.node(decl_rel) else {
        return "(no callees)".to_string();
    };
    let sites = callee_sites(graph, node, leaf_of(symbol), decl_line).unwrap_or_default();
    let mut seen: HashSet<(&str, &str, &str)> = HashSet::new();
    let unique: Vec<&CallInfo> = sites.iter().filter(|c| seen.insert((c.kind, c.recv.as_str(), c.name.as_str()))).collect();
    if unique.is_empty() {
        return "(no callees)".to_string();
    }
    let effective_lang = language.or(Some(node.lang));
    let mut decls: HashMap<&str, Option<super::hits::Hit>> = HashMap::new();
    let mut rows = vec![format!("# callees of {symbol} in {}", node.rel)];
    let mut externals: Vec<&str> = Vec::new();
    for call in unique.iter().take(CAP) {
        let decl = decls.entry(call.name.as_str()).or_insert_with(|| callee_declaration(graph, &call.name, effective_lang, &node.rel)).as_ref().filter(|d| {
            d.declaration_like
                && (call.kind != "method"
                    || call.recv.is_empty()
                    || d.rel == node.rel
                    || node.resolved_imports.contains(&d.rel)
                    || node.resolved_imports.iter().any(|imp| graph.node(imp).is_some_and(|m| m.resolved_imports.contains(&d.rel))))
        });
        match decl {
            Some(d) => {
                let enclosing = if call.in_symbol.is_empty() { "(in ?)".to_string() } else { format!("(in {})", call.in_symbol) };
                let origin = format!("\tkind={}{}", call.kind, if call.recv.is_empty() { String::new() } else { format!(" recv={}", call.recv) });
                rows.push(format!("{}\tL{}:{}\tdecl {}:{}\t{enclosing}{origin}", call.name, call.line, call.col + 1, d.rel, d.line));
            }
            None => {
                if !externals.contains(&call.name.as_str()) {
                    externals.push(call.name.as_str());
                }
            }
        }
    }
    if !externals.is_empty() {
        let shown: Vec<&str> = externals.iter().take(EXTERNAL_LIST_CAP).copied().collect();
        let more = if externals.len() > EXTERNAL_LIST_CAP { format!(", ... +{} more", externals.len() - EXTERNAL_LIST_CAP) } else { String::new() };
        rows.push(format!("# external/builtin ({}): {}{more}", externals.len(), shown.join(", ")));
    }
    if unique.len() > CAP {
        rows.push(format!("... +{} more callees (cap={CAP})", unique.len() - CAP));
    }
    rows.join("\n")
}
