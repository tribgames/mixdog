//! The mode answers over a built graph. A mode handler gets the resolved anchor
//! (`rel`/`node` for a file, `scope_prefix` for a directory) and returns its text.

use std::{cmp::Ordering, collections::HashMap, path::Path, sync::LazyLock};

use mixdog_graph_host::wire::SourceSpan;
use regex::Regex;

use super::args::Args;
use super::graph::{Graph, Node};
use super::hits::{
    FindOptions, Hit, compare_native_declarations, definition_across_graph, find_declaration_hits, find_hits, find_hits_in_file, leaf_of, native_hit,
};
use super::outline::outline_rows;
use super::output::Listing;
use super::refs::{Scope, TransitiveOptions, format_callees, format_callers, format_references, format_transitive_callers, importer_reference_counts};
use super::symbols::Sym;
use super::util::{cap_list, name_cmp};

const LIST_CAP: usize = 200;

pub(super) struct Ctx<'a> {
    pub args: &'a Args,
    pub cwd: &'a Path,
    /// The caller's own cwd; differs from `cwd` when the call was re-rooted.
    pub default_cwd: &'a Path,
    pub graph: &'a Graph,
    pub norm_file: Option<&'a str>,
    pub rel: Option<String>,
    pub node: Option<&'a Node>,
    pub scope_prefix: Option<String>,
    pub needs_full_graph: Option<&'a std::cell::Cell<bool>>,
}

impl Ctx<'_> {
    /// Node names the graph root by the explicit `cwd` argument as written (`baseCwd = args.cwd.trim()`) when the
    /// call ran there, else by the resolved root.
    fn cwd_text(&self) -> String {
        match self.args.cwd.as_deref().map(str::trim) {
            Some(raw) if super::roots::path_key(&super::roots::abs_from(self.default_cwd, raw)) == super::roots::path_key(self.cwd) => raw.to_owned(),
            _ => self.cwd.to_string_lossy().into_owned(),
        }
    }

    fn scope(&self) -> Scope<'_> {
        Scope { file_rel: self.rel.as_deref(), prefix: self.scope_prefix.as_deref() }
    }

    fn language(&self) -> Option<&str> {
        self.args.language.as_deref()
    }
}

pub(super) fn file_not_found(mode: &str, norm_file: Option<&str>, graph: &Graph) -> String {
    let shown = norm_file.unwrap_or("(missing file)");
    append_same_basename_hint(format!("Error: code_graph {mode}: file not found in graph: {shown}"), norm_file, graph)
}

/// Why a file the graph does not hold is not there, as far as the disk says: absence from the graph proves only that, so
/// "exists on disk" is said only of a path observed there, and a cause only when it is known (a type the graph does not
/// index, a file over the size limit, a graph that left files out).
fn not_in_graph(file: &str, graph: &Graph) -> String {
    let path = std::path::Path::new(file);
    let path = if path.is_absolute() { path.to_path_buf() } else { graph.root().join(file) };
    // A file the graph could not verify this time is unknown, not absent.
    if let Ok(rel) = path.strip_prefix(graph.root())
        && graph.unverified.iter().any(|u| *u == rel.to_string_lossy().replace('\\', "/"))
    {
        return " — the file changed while it was being read, so it is not in the graph this time; ask again.".to_owned();
    }
    match mixdog_fsio::metadata(&mixdog_fsio::Unlaned, &path) {
        Ok(meta) if meta.is_dir() => " — that path is a directory on disk, not a file; name a file in it.".to_owned(),
        Ok(meta) => {
            let cause = if path.extension().and_then(|e| e.to_str()).and_then(mixdog_graph::lang::lang_for).is_none() {
                "; its type is not one the graph indexes".to_owned()
            } else if meta.len() > mixdog_graph::MAX_FILE_BYTES {
                "; it is larger than the size the graph indexes".to_owned()
            } else {
                String::new()
            };
            format!(" — it exists on disk but is not in this graph{cause}; use grep/read on it directly.")
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => " — no file exists at that path on disk.".to_owned(),
        Err(e) => format!(" — it is not in this graph, and the disk could not be checked: {e}."),
    }
}

fn append_same_basename_hint(message: String, norm_file: Option<&str>, graph: &Graph) -> String {
    let raw = norm_file.unwrap_or("").replace('\\', "/");
    let base = raw.rsplit('/').next().unwrap_or("").to_lowercase();
    if base.is_empty() {
        return message;
    }
    let matches: Vec<&str> =
        graph.nodes.iter().map(|n| n.rel.as_str()).filter(|rel| rel.rsplit('/').next().unwrap_or("").to_lowercase() == base).take(3).collect();
    let why = not_in_graph(norm_file.unwrap_or(""), graph);
    if matches.is_empty() {
        return format!("{message}{why}");
    }
    let listed = matches.iter().map(|m| format!("\"{m}\"")).collect::<Vec<_>>().join(", ");
    format!("{message}{why} If you meant the indexed source, same filename is indexed at: {listed}.")
}

fn required_symbol(mode: &str, args: &Args) -> Result<String, String> {
    args.symbol.clone().ok_or_else(|| format!("code_graph {mode}: \"symbols\" is required."))
}

fn page_number(args: &Args) -> usize {
    args.page.map_or(1, |p| if p.is_finite() { p.floor().max(1.0) as usize } else { 1 })
}

/// A file's outline, optionally narrowed to the rows that mention a keyword and paginated.
pub(super) fn filter_symbol_outline(node: &Node, args: &Args) -> String {
    let keywords = args.symbol_list();
    let items = outline_rows(node, None, 0);
    if items.is_empty() {
        return "(no symbols)".to_string();
    }
    let per_page = args.user_limit().unwrap_or(LIST_CAP).max(1);
    let page = page_number(args);
    let filtered: Vec<String> = if keywords.is_empty() {
        items
    } else {
        let needles: Vec<String> = keywords.iter().map(|k| k.to_lowercase()).collect();
        let lines: Vec<String> = items
            .into_iter()
            .filter(|line| {
                let lower = line.to_lowercase();
                needles.iter().any(|n| lower.contains(n))
            })
            .collect();
        if lines.is_empty() {
            let quoted = keywords.iter().map(|k| serde_json::to_string(k).unwrap_or_default()).collect::<Vec<_>>().join(", ");
            return format!("(no symbols matching {quoted})");
        }
        lines
    };
    let total = filtered.len();
    let start = (page - 1).saturating_mul(per_page);
    if start >= total {
        return format!("(outline page {page} is past the end; total {total} declarations, last page is {})", total.div_ceil(per_page));
    }
    let end = start.saturating_add(per_page).min(total);
    let mut kept: Vec<String> = Vec::new();
    if page > 1 {
        kept.push(format!("# outline page {page}, items {}-{end} of {total}", start + 1));
    }
    kept.extend(filtered[start..end].iter().cloned());
    if end < total {
        let more = total - end;
        kept.push(format!("[+{more} more declarations — pass page:{} (or raise limit) to see them]", page + 1));
    }
    kept.join("\n")
}

/// Whether an outline answer lists declarations: a missing file, an empty outline, a filter that matched nothing and a page
/// past the end are each one error or parenthesized line.
pub(super) fn lists_declarations(text: &str) -> bool {
    !super::dispatch::is_error_body(text) && !text.starts_with('(')
}

/// The line an outline answer ends with: the calls for a listed declaration's body, its incoming calls (both anchored on
/// the outlined `file`, when the answer has one) and its mentions across the project.
pub(super) fn outline_next_steps(file: Option<&str>) -> String {
    let files = file.map_or_else(|| "files:<its file>".to_owned(), |f| format!("files:{}", serde_json::Value::from(f)));
    format!("next: definition (body) or callers (incoming calls) with symbols:<name> {files}; references (project-wide mentions) with symbols:<name>, no files")
}

fn explainer_summary(ctx: &Ctx<'_>, node: &Node) -> String {
    let imports_iter = ctx.graph.node_index(&node.rel).map(|idx| ctx.graph.import_rels_of(idx));
    let total_imports = imports_iter.as_ref().map_or(0, ExactSizeIterator::len);
    let imports: Vec<&str> = imports_iter.into_iter().flatten().take(8).collect();
    let outline = outline_rows(node, Some(ctx.args.depth.unwrap_or(1.0)), 120);
    let mut parts = vec![format!("file: {}", node.rel), format!("language: {}", node.lang)];
    if !outline.is_empty() {
        parts.push(format!("outline:\n{}", outline.join("\n")));
    }
    if !imports.is_empty() {
        let more = total_imports - imports.len();
        parts.push(format!(
            "imports: {}{}",
            imports.join(", "),
            if more > 0 { format!(", … +{more} more (mode:imports for full list)") } else { String::new() }
        ));
    }
    if outline.is_empty() {
        let head = node.read().text().split('\n').take(6).collect::<Vec<_>>().join("\n");
        let head = super::util::head_chars(head.trim(), 420);
        if !head.is_empty() {
            parts.push(format!("head:\n{head}"));
        }
    }
    parts.join("\n")
}

pub(super) fn overview(ctx: &Ctx<'_>) -> String {
    if ctx.rel.is_some() && ctx.node.is_none() {
        return file_not_found("overview", ctx.norm_file, ctx.graph);
    }
    if let Some(node) = ctx.node {
        return explainer_summary(ctx, node);
    }
    let scoped: Vec<(usize, &Node)> = ctx
        .graph
        .nodes
        .iter()
        .enumerate()
        .filter(|(_, n)| match ctx.scope_prefix.as_deref() {
            Some(p) => n.rel == p.trim_end_matches('/') || n.rel.starts_with(p),
            None => true,
        })
        .collect();
    if let Some(prefix) = &ctx.scope_prefix
        && scoped.is_empty()
    {
        return format!("(no indexed files under {prefix})");
    }
    let mut by_lang: Vec<(&str, usize)> = Vec::new();
    for (_, n) in &scoped {
        match by_lang.iter_mut().find(|(l, _)| *l == n.lang) {
            Some(entry) => entry.1 += 1,
            None => by_lang.push((n.lang, 1)),
        }
    }
    by_lang.sort_by_key(|entry| std::cmp::Reverse(entry.1));
    let mut lines: Vec<String> = Vec::new();
    if let Some(prefix) = &ctx.scope_prefix {
        lines.push(format!("scope\t{prefix}"));
    }
    lines.push(format!("files\t{}", scoped.len()));
    lines.push(format!("edges\t{}", scoped.iter().map(|&(idx, _)| ctx.graph.import_indices_of(idx).len()).sum::<usize>()));
    lines.extend(by_lang.iter().map(|(l, c)| format!("{l}\t{c}")));
    lines.join("\n")
}

pub(super) fn imports(ctx: &Ctx<'_>) -> String {
    let Some(node) = ctx.node else {
        return file_not_found("imports", ctx.norm_file, ctx.graph);
    };
    let imports_iter = ctx.graph.node_index(&node.rel).map(|idx| ctx.graph.import_rels_of(idx));
    let resolved_total = imports_iter.as_ref().map_or(0, ExactSizeIterator::len);
    let resolved: Vec<&str> = imports_iter.into_iter().flatten().take(LIST_CAP).collect();
    let raw: Vec<&String> = node.raw_imports.iter().take(LIST_CAP).collect();
    let mut parts: Vec<String> = Vec::new();
    if !resolved.is_empty() {
        parts.push(resolved.join("\n"));
    }
    if !raw.is_empty() {
        parts.push(format!("# raw\n{}", raw.iter().map(|s| s.as_str()).collect::<Vec<_>>().join("\n")));
    }
    if resolved_total > resolved.len() || node.raw_imports.len() > raw.len() {
        parts.push(format!("[truncated — showing first {LIST_CAP} of {resolved_total} resolved / {} raw imports]", node.raw_imports.len()));
    }
    if parts.is_empty() { "(no imports)".to_string() } else { parts.join("\n\n") }
}

struct Neighbors {
    imports: Vec<String>,
    importers: Vec<String>,
    structural: Vec<String>,
}

fn neighbors(node: &Node, graph: &Graph) -> Neighbors {
    let imports = graph.imports(&node.rel);
    let importers = graph.dependents(&node.rel);
    let mut structural: Vec<String> = imports.iter().chain(&importers).cloned().collect();
    structural.sort();
    structural.dedup();
    Neighbors { imports, importers, structural }
}

pub(super) fn impact(ctx: &Ctx<'_>, listing: &mut Option<Listing>) -> String {
    let Some(node) = ctx.node else {
        return file_not_found("impact", ctx.norm_file, ctx.graph);
    };
    let target = ctx.args.symbol.clone().unwrap_or_default();
    let n = neighbors(node, ctx.graph);
    let symbols: Vec<String> = if target.is_empty() {
        let mut names: Vec<String> = Vec::new();
        for s in &node.symbols {
            if !s.name.is_empty() && !names.iter().any(|n| n == s.name) {
                names.push(s.name.to_owned());
            }
        }
        names
    } else {
        vec![target.clone()]
    };
    struct Row {
        symbol: String,
        references: usize,
        callers: Vec<String>,
    }
    let mut rows: Vec<Row> = Vec::new();
    let mut external_callers: Vec<String> = Vec::new();
    let mut external_references = 0;
    for symbol in &symbols {
        let (count, callers) = importer_reference_counts(ctx.graph, &node.rel, symbol);
        if count == 0 {
            continue;
        }
        for c in &callers {
            if !external_callers.contains(c) {
                external_callers.push(c.clone());
            }
        }
        external_references += count;
        rows.push(Row { symbol: symbol.clone(), references: count, callers });
    }
    external_callers.sort();
    rows.sort_by(|a, b| b.references.cmp(&a.references).then_with(|| name_cmp(&a.symbol, &b.symbol)));
    let mut lines = vec![
        "# impact: importer-restricted name matches; not binding-resolved references.".to_string(),
        "# Counts include import/declaration occurrences and unrelated same-named identifiers.".to_string(),
        "# Aliases, namespace members, and unrecognized re-export paths may be missed.".to_string(),
        "# Zero matches does not establish that a symbol is unused; verify with grep/read.".to_string(),
        format!("file\t{}", node.rel),
        format!("language\t{}", node.lang),
        format!("imports\t{}", n.imports.len()),
        format!("importers\t{}", n.importers.len()),
        format!("structural\t{}", n.structural.len()),
        format!("scanned_symbols\t{}", symbols.len()),
        format!("external_name_matches\t{external_references}"),
        format!("matching_files\t{}", external_callers.len()),
    ];
    if !target.is_empty() {
        lines.push(format!("symbol\t{target}"));
    }
    let (page, limit) = (page_number(ctx.args), ctx.args.user_limit().unwrap_or(LIST_CAP));
    // A later page is the rows alone: the lists around them stand on the first.
    if page == 1 && !n.structural.is_empty() {
        lines.push(String::new());
        lines.push("# structural".to_string());
        lines.extend(cap_list(n.structural, LIST_CAP));
    }
    let total = rows.len();
    let mut after = Vec::new();
    if let Some(shown) = Listing::page(page, limit, total, lines.len() + 2) {
        lines.push(String::new());
        lines.push(if page > 1 { shown.heading("symbol name matches", page) } else { "# symbol name matches".to_string() });
        if shown.more() > 0 {
            after.push(format!("... +{} more of {total} symbols (pass page:{} to continue)", shown.more(), page + 1));
        }
        rows = rows.split_off(shown.start);
        rows.truncate(shown.rows);
        *listing = Some(shown);
    } else if total > 0 {
        return format!("(impact page {page} is past the end; total {total} symbols, last page is {})", total.div_ceil(limit));
    }
    if page == 1 && !external_callers.is_empty() {
        after.push(String::new());
        after.push("# matching files".to_string());
        after.extend(cap_list(external_callers, LIST_CAP));
    }
    // A row names its files on one line, thousands of them for a file imported everywhere: as many as the answer has room
    // for, or that line alone would push the rows out of it.
    let bytes = |lines: &[String]| lines.iter().map(|line| line.len() + 1).sum::<usize>();
    let around = bytes(&lines) + bytes(&after);
    let row_lines = |names: usize| -> Vec<String> {
        rows.iter()
            .map(|row| {
                let more = row.callers.len().saturating_sub(names);
                let suffix = if row.callers.is_empty() { String::new() } else { format!(" -> {}", row.callers[..row.callers.len() - more].join(", ")) };
                let more = if more > 0 { format!(", +{more} more") } else { String::new() };
                format!("{}\tname_matches={}\tfiles={}{suffix}{more}", row.symbol, row.references, row.callers.len())
            })
            .collect()
    };
    let mut shown = row_lines(usize::MAX);
    let mut names = LIST_CAP;
    while around + bytes(&shown) > super::output::max_bytes() && names > 0 {
        shown = row_lines(names);
        names /= 2;
    }
    lines.extend(shown);
    lines.extend(after);
    lines.join("\n")
}

struct Anchor {
    rel: Option<String>,
    norm: Option<String>,
    note: Option<String>,
}

fn infer_anchor(ctx: &Ctx<'_>) -> Result<Anchor, String> {
    let candidates: Vec<String> = ctx.args.symbols.iter().cloned().chain(ctx.args.symbol.clone()).filter(|s| !s.trim().is_empty()).collect();
    for s in &candidates {
        let hits = find_hits(ctx.graph, s, None);
        let usable: Vec<&Hit> = hits.iter().filter(|h| ctx.graph.node(&h.rel).is_some()).collect();
        let mut pool: Vec<&Hit> = if usable.is_empty() { hits.iter().collect() } else { usable };
        if pool.is_empty() {
            continue;
        }
        pool.sort_by(|a, b| name_cmp(&a.rel, &b.rel));
        let primary = pool.iter().find(|h| h.declaration_like).unwrap_or(&pool[0]);
        let mut note = format!("# note: importers resolved from symbol '{s}' → {}", primary.rel);
        let mut others: Vec<&str> = Vec::new();
        for h in &pool {
            if h.rel != primary.rel && !others.contains(&h.rel.as_str()) {
                others.push(&h.rel);
            }
        }
        if !others.is_empty() {
            note.push_str(&format!("\n# note: '{s}' also defined in: {}", others.join(", ")));
        }
        return Ok(Anchor { rel: Some(primary.rel.clone()), norm: Some(primary.rel.clone()), note: Some(note) });
    }
    let path_like =
        candidates.iter().find(|s| s.contains(['/', '\\']) || s.rsplit_once('.').is_some_and(|(_, ext)| mixdog_graph::lang::lang_for(ext).is_some()));
    if let Some(p) = path_like {
        let abs = super::roots::abs_from(ctx.cwd, p);
        let rel = super::dispatch::display_rel(&abs, ctx.cwd);
        if ctx.graph.node(&rel).is_some() {
            return Ok(Anchor { rel: Some(rel), norm: Some(p.clone()), note: Some(format!("# note: treated symbol '{p}' as file")) });
        }
    }
    Err(if candidates.is_empty() {
        "code_graph importers: \"files\" is required.".to_string()
    } else {
        format!("code_graph importers: \"files\" is required; no indexed file matches {}", candidates.join(", "))
    })
}

static IMPORTISH_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?:^|\W)(?:import|require)\b|\bfrom\s*['"]"#).expect("static pattern"));

struct ImportNeedles {
    slash_base: String,
    slash_stem: String,
    sq_base: String,
    dq_base: String,
}

impl ImportNeedles {
    fn new(basename: &str, stem: &str) -> Self {
        Self { slash_base: format!("/{basename}"), slash_stem: format!("/{stem}"), sq_base: format!("'{basename}'"), dq_base: format!("\"{basename}\"") }
    }
}

/// `dep:line` when the importer's source shows the import line, else `dep`.
fn import_line_ref(graph: &Graph, dep: &str, needles: &ImportNeedles) -> String {
    let Some(node) = graph.node(dep) else {
        return dep.to_string();
    };
    let source = node.read();
    for (i, line) in source.lines().iter().enumerate() {
        if !IMPORTISH_RE.is_match(line) {
            continue;
        }
        if line.contains(&needles.slash_base) || line.contains(&needles.slash_stem) || line.contains(&needles.sq_base) || line.contains(&needles.dq_base) {
            return format!("{dep}:{}", i + 1);
        }
    }
    dep.to_string()
}

pub(super) fn importers(ctx: &Ctx<'_>, listing: &mut Option<Listing>) -> Result<String, String> {
    let anchor = if ctx.rel.is_some() || ctx.norm_file.is_some() {
        Anchor { rel: ctx.rel.clone(), norm: ctx.norm_file.map(str::to_string), note: None }
    } else {
        infer_anchor(ctx)?
    };
    let Some(anchor_rel) = anchor.rel.as_deref().filter(|r| ctx.graph.node(r).is_some()) else {
        return Ok(file_not_found("importers", anchor.norm.as_deref(), ctx.graph));
    };
    let all = ctx.graph.dependents(anchor_rel);
    if all.is_empty() {
        return Ok("(no importers)".to_string());
    }
    let basename = anchor_rel.rsplit('/').next().unwrap_or(anchor_rel);
    let stem = basename.rsplit_once('.').map_or(basename, |(s, _)| s);
    let needles = ImportNeedles::new(basename, stem);
    let (total, page, limit) = (all.len(), page_number(ctx.args), ctx.args.user_limit().unwrap_or(LIST_CAP));
    let mut lines: Vec<String> = anchor.note.into_iter().collect();
    let head = lines.iter().map(|note| note.matches('\n').count() + 1).sum::<usize>() + usize::from(page > 1);
    let Some(shown) = Listing::page(page, limit, total, head) else {
        return Ok(format!("(importers page {page} is past the end; total {total} importers, last page is {})", total.div_ceil(limit)));
    };
    if page > 1 {
        lines.push(shown.heading("importers", page));
    }
    lines.extend(all[shown.start..shown.start + shown.rows].iter().map(|dep| import_line_ref(ctx.graph, dep, &needles)));
    if shown.more() > 0 {
        lines.push(format!("... +{} more of {total} importers (pass page:{} to continue)", shown.more(), page + 1));
    }
    *listing = Some(shown);
    Ok(lines.join("\n"))
}

pub(super) fn outline(ctx: &Ctx<'_>) -> String {
    match ctx.node {
        Some(node) => filter_symbol_outline(node, ctx.args),
        None => file_not_found("outline", ctx.norm_file, ctx.graph),
    }
}

pub(super) fn name_search(ctx: &Ctx<'_>) -> Result<String, String> {
    // The integer clamp is the one that holds for a NaN limit, which the float clamp passes through as 0.
    let limit = (ctx.args.limit.unwrap_or(30.0).clamp(1.0, 500.0) as usize).clamp(1, 500);
    let mut keywords: Vec<String> = ctx.args.symbols.iter().map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
    if keywords.is_empty() {
        keywords.extend(ctx.args.symbol.clone());
    }
    if keywords.is_empty() {
        return Err("code_graph name_search: \"symbols\" is required.".to_string());
    }
    if ctx.rel.is_some() && ctx.node.is_none() {
        return Ok(file_not_found("name_search", ctx.norm_file, ctx.graph));
    }
    let search = |kw: &str| search_keyword(ctx, kw, limit);
    if keywords.len() == 1 {
        return Ok(search(&keywords[0]));
    }
    let mut seen: Vec<String> = Vec::new();
    let mut sections: Vec<String> = Vec::new();
    for kw in &keywords {
        let result = search(kw);
        if seen.contains(&result) {
            continue;
        }
        sections.push(format!("# name_search {kw}\n{result}"));
        seen.push(result);
    }
    Ok(sections.join("\n\n"))
}

fn tokenize_keyword(s: &str) -> Vec<String> {
    let mut spaced = String::new();
    let mut prev: Option<char> = None;
    for c in s.chars() {
        if let Some(p) = prev
            && (p.is_ascii_lowercase() || p.is_ascii_digit())
            && c.is_ascii_uppercase()
        {
            spaced.push(' ');
        }
        spaced.push(c);
        prev = Some(c);
    }
    spaced.split(|c: char| !c.is_ascii_alphanumeric()).filter(|t| !t.is_empty()).map(str::to_lowercase).collect()
}

fn token_start_offsets(sym: &str) -> Vec<usize> {
    let mut starts = Vec::new();
    let (mut prev_alnum, mut prev_upper) = (false, false);
    for (i, c) in sym.chars().enumerate() {
        if !c.is_ascii_alphanumeric() {
            prev_alnum = false;
            prev_upper = false;
            continue;
        }
        let upper = c.is_ascii_uppercase();
        if !prev_alnum || (upper && !prev_upper) {
            starts.push(i);
        }
        prev_alnum = true;
        prev_upper = upper;
    }
    starts
}

fn contiguous_match_token_aligned(sym: &str, sym_lower: &str, key: &[char], lead: usize) -> bool {
    let len = key.len();
    let sym_lower: Vec<char> = sym_lower.chars().collect();
    let starts = token_start_offsets(sym);
    let mut from = 0;
    while from + len <= sym_lower.len() {
        let Some(idx) = (from..=sym_lower.len() - len).find(|i| sym_lower[*i..*i + len] == key[..]) else {
            return false;
        };
        let end = idx + len;
        let effective = idx + lead;
        if starts.contains(&effective) {
            return true;
        }
        if !starts.iter().any(|s| *s > effective && *s < end) {
            return true;
        }
        from = idx + 1;
    }
    false
}

fn ordered_token_match(sym_lower: &str, tokens: &[String]) -> bool {
    let mut from = 0;
    for t in tokens {
        match sym_lower[from..].find(t.as_str()) {
            Some(i) => from += i + t.len(),
            None => return false,
        }
    }
    true
}

struct Entry<'a> {
    name: &'a str,
    lower_name: String,
    rank: Option<(usize, usize, usize)>,
    declaration: Option<(&'a Node, Sym<'a>)>,
}

fn compare_entries(a: &Entry<'_>, b: &Entry<'_>) -> Ordering {
    match (a.rank, b.rank) {
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (ka, kb) => ka.cmp(&kb).then_with(|| a.lower_name.cmp(&b.lower_name)).then_with(|| b.name.cmp(a.name)),
    }
}

fn contains_ascii_ci(haystack: &str, needle_lower: &str) -> bool {
    let n = needle_lower.as_bytes();
    if n.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    h.len() >= n.len() && h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

fn search_keyword(ctx: &Ctx<'_>, keyword: &str, limit: usize) -> String {
    let clean = keyword.trim();
    if clean.is_empty() {
        return "(no keyword)".to_string();
    }
    let lower_key = clean.to_lowercase();
    let key: Vec<char> = lower_key.chars().collect();
    let lead = key.iter().position(|c| c.is_ascii_lowercase() || c.is_ascii_digit()).unwrap_or(key.len());
    let key_tokens = tokenize_keyword(clean);
    let first_needle = if key_tokens.len() >= 2 { key_tokens[0].as_str() } else { lower_key.as_str() };
    let ascii_prefilter = first_needle.is_ascii() && !first_needle.is_empty();
    let scope = ctx.scope();
    let language = ctx.language();
    let rank_of = |name: &str| {
        if ascii_prefilter && name.is_ascii() && !contains_ascii_ci(name, first_needle) {
            return None;
        }
        let lower_name = name.to_lowercase();
        let found = lower_name.find(&lower_key);
        if !(found.is_some() && contiguous_match_token_aligned(name, &lower_name, &key, lead)
            || key_tokens.len() >= 2 && ordered_token_match(&lower_name, &key_tokens))
        {
            return None;
        }
        let rank = found.map(|idx| (lower_name.chars().count(), usize::from(idx != 0), lower_name[..idx].chars().count()));
        Some((lower_name, rank))
    };
    let mut by_name: HashMap<&str, Entry<'_>> = HashMap::new();
    if let Some(node) = ctx.node {
        if language.is_none_or(|l| node.lang == l) && scope.contains(&node.rel) {
            for sym in &node.symbols {
                let name = sym.name.trim();
                let entry = match by_name.entry(name) {
                    std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::hash_map::Entry::Vacant(entry) => {
                        let Some((lower_name, rank)) = rank_of(name) else { continue };
                        entry.insert(Entry { name, lower_name, rank, declaration: None })
                    }
                };
                if sym.start_line > 0 && entry.declaration.is_none_or(|current| compare_native_declarations((node, sym), current).is_lt()) {
                    entry.declaration = Some((node, sym));
                }
            }
        }
    } else {
        let (groups, postings) = ctx.graph.symbol_groups();
        for group in groups {
            let raw_name = ctx.graph.nodes[group.rep_node as usize].symbols.get(group.rep_sym as usize).name;
            let name = raw_name.trim();
            let Some((lower_name, rank)) = rank_of(name) else { continue };
            let group_postings = &postings[group.start as usize..(group.start + group.len) as usize];
            for &node_idx in group_postings {
                let node = &ctx.graph.nodes[node_idx as usize];
                if language.is_some_and(|l| node.lang != l) || !scope.contains(&node.rel) {
                    continue;
                }
                for sym in node.symbols.iter().filter(|s| s.name == raw_name) {
                    let entry = by_name.entry(name).or_insert_with(|| Entry { name, lower_name: lower_name.clone(), rank, declaration: None });
                    if sym.start_line > 0 && entry.declaration.is_none_or(|current| compare_native_declarations((node, sym), current).is_lt()) {
                        entry.declaration = Some((node, sym));
                    }
                }
            }
        }
    }
    let total = by_name.len();
    if total == 0 {
        if let Some(flag) = ctx.needs_full_graph {
            flag.set(true);
        }
        let scope_label = ctx.rel.clone().or_else(|| ctx.scope_prefix.clone()).map(|s| format!(" scope={s}")).unwrap_or_default();
        return format!(
            "(no symbol keyword matches in cwd={}{scope_label})\ngraph: nodes={}{}",
            ctx.cwd_text(),
            ctx.graph.nodes.len(),
            language.map(|l| format!(", language={l}")).unwrap_or_default()
        );
    }
    let (mut resolved, mut unresolved): (Vec<_>, Vec<_>) = by_name.into_values().partition(|e| e.declaration.is_some());
    let resolved_total = resolved.len();
    if resolved_total > limit {
        resolved.select_nth_unstable_by(limit, compare_entries);
        resolved.truncate(limit);
    }
    resolved.sort_unstable_by(compare_entries);
    let mut lines = vec![format!("# name_search keyword={clean} matches={total} shown={}", resolved.len())];
    for e in resolved {
        let Some(hit) = e.declaration.and_then(|(node, sym)| native_hit(node, &sym)) else { continue };
        let facts = hit.facts();
        lines.push(format!(
            "{}\t{}{}{}",
            e.name,
            hit.location(),
            if facts.is_empty() { String::new() } else { format!("\t{facts}") },
            hit.sig.as_ref().map(|s| format!("\t{s}")).unwrap_or_default()
        ));
    }
    if resolved_total > limit {
        lines.push(format!("...+{} more resolved (cap={limit})", resolved_total - limit));
    }
    if !unresolved.is_empty() {
        unresolved.sort_unstable_by(compare_entries);
        lines.push(format!(
            "+{} unresolved name variants (token-only, no declaration — definition will miss these; grep to locate): {}",
            unresolved.len(),
            unresolved.iter().map(|e| e.name).collect::<Vec<_>>().join(", ")
        ));
    }
    lines.join("\n")
}

pub(super) fn definition(ctx: &Ctx<'_>, sources: &mut Vec<SourceSpan>) -> Result<String, String> {
    if ctx.rel.is_some() && ctx.node.is_none() {
        return Ok(file_not_found("definition", ctx.norm_file, ctx.graph));
    }
    let symbol = ctx
        .args
        .symbol
        .clone()
        .ok_or_else(|| "code_graph definition: \"symbols\" is required; for a file's declarations use mode:\"outline\" with \"files\".".to_string())?;
    let limit = ctx.args.limit.unwrap_or(20.0).clamp(1.0, 500.0) as usize;
    let file_rel = ctx.rel.as_deref();
    Ok(definition_across_graph(
        ctx.graph,
        &symbol,
        &ctx.cwd_text(),
        FindOptions {
            language: ctx.language(),
            limit,
            fixed_limit: false,
            file_rel,
            body: (ctx.args.body != Some(false)).then_some(sources),
            check_outside: file_rel.is_some(),
            needs_full_graph: ctx.needs_full_graph,
            scope_note: (ctx.cwd != ctx.default_cwd).then(|| ctx.cwd_text()),
        },
    ))
}

/// The answer for an owner-qualified name (`Type/method`) that no declaration carries: the definition miss, which names
/// the owners its last segment is declared under. The usage modes match identifiers by name, so they run only once the
/// qualified name resolves to a declaration.
fn unknown_qualified(ctx: &Ctx<'_>, symbol: &str) -> Option<String> {
    if leaf_of(symbol) == symbol.trim() || !find_declaration_hits(ctx.graph, symbol, ctx.language()).is_empty() {
        return None;
    }
    Some(definition_across_graph(
        ctx.graph,
        symbol,
        &ctx.cwd_text(),
        FindOptions {
            language: ctx.language(),
            limit: 1,
            fixed_limit: true,
            file_rel: None,
            body: None,
            check_outside: false,
            needs_full_graph: None,
            scope_note: None,
        },
    ))
}

pub(super) fn references(ctx: &Ctx<'_>, sources: &mut Vec<SourceSpan>) -> Result<String, String> {
    let symbol = required_symbol("references", ctx.args)?;
    let name = leaf_of(&symbol);
    let language = ctx.language();
    if let Some(l) = language
        && !ctx.graph.nodes.iter().any(|n| n.lang == l)
    {
        return Err(format!("code_graph references: no indexed files with language '{l}' in this project"));
    }
    if let Some(miss) = unknown_qualified(ctx, &symbol) {
        return Ok(miss);
    }
    let narrowed = ctx.rel.is_some() || ctx.scope_prefix.is_some() || language.is_some();
    let lang = match scoped_call_context("references", ctx, name)? {
        Ok(lang) => lang,
        Err(text) => return Ok(text),
    };
    let limit = ctx.args.user_limit().unwrap_or(200);
    let page = page_number(ctx.args);
    let list = format_references(ctx.graph, name, lang.as_deref(), ctx.scope(), limit, page);
    let list = if list == "(no references)"
        && let Some(rel) = ctx.rel.as_deref()
        && ctx.node.is_some_and(|n| n.symbols.iter().any(|s| s.name == name))
    {
        format!(
            "(no references in {rel}; note: for references, files narrows where usages are searched — omit files to search project-wide, or use mode:\"callers\" to select a declaration anchor)"
        )
    } else if narrowed {
        list
    } else {
        super::hits::augment_no_hit(list, "(no references)", ctx.graph, &ctx.cwd_text(), &symbol)
    };
    let declaration = definition_across_graph(
        ctx.graph,
        &symbol,
        &ctx.cwd_text(),
        FindOptions {
            language: lang.as_deref(),
            limit: 1,
            fixed_limit: true,
            file_rel: ctx.rel.as_deref(),
            body: (ctx.args.body == Some(true)).then_some(sources),
            check_outside: false,
            needs_full_graph: None,
            // Node's references mode passes no `defaultCwd`, so its declaration never notes a scope.
            scope_note: None,
        },
    );
    let matched_by = if name == symbol { String::new() } else { format!("# usages of the name '{name}'; the owner is not binding-resolved\n") };
    super::output::shift_sources(sources, 1);
    Ok(format!("# declaration\n{declaration}\n\n# references\n{matched_by}{list}"))
}

/// Resolve the language a scoped call query runs with, or the answer when the anchor does
/// not hold the symbol. Never infers a language from outside the scope that excludes it.
fn scoped_call_context(mode: &str, ctx: &Ctx<'_>, symbol: &str) -> Result<Result<Option<String>, String>, String> {
    let explicit = ctx.language().map(str::to_string);
    if ctx.rel.is_some() {
        let Some(node) = ctx.node else {
            return Ok(Err(file_not_found(mode, ctx.norm_file, ctx.graph)));
        };
        if node.has_token(symbol) || node.read().text().contains(symbol) {
            return Ok(Ok(explicit.or_else(|| Some(node.lang.to_string()))));
        }
        return Ok(Err(format!(
            "Error: code_graph {mode}: symbol \"{symbol}\" not found in {}",
            ctx.norm_file.map(str::to_string).or(ctx.rel.clone()).unwrap_or_default()
        )));
    }
    if explicit.is_some() {
        return Ok(Ok(explicit));
    }
    if ctx.scope_prefix.is_some() {
        let scope = ctx.scope();
        let tok_id = ctx.graph.token_id(symbol);
        let mut token_langs: Vec<&str> = Vec::new();
        let mut all_langs: Vec<&str> = Vec::new();
        let mut declared_lang: Option<&str> = None;
        for node in &ctx.graph.nodes {
            if !scope.contains(&node.rel) {
                continue;
            }
            if !all_langs.contains(&node.lang) {
                all_langs.push(node.lang);
            }
            if tok_id.is_some_and(|id| node.has_token_id(id)) {
                if !token_langs.contains(&node.lang) {
                    token_langs.push(node.lang);
                }
                if declared_lang.is_none() && node.symbols.iter().any(|s| s.name == symbol) {
                    declared_lang = Some(node.lang);
                }
            }
        }
        let chosen = if let Some(l) = declared_lang {
            Some(l.to_string())
        } else if token_langs.len() == 1 {
            Some(token_langs[0].to_string())
        } else if token_langs.is_empty() && all_langs.len() == 1 {
            Some(all_langs[0].to_string())
        } else {
            None
        };
        return Ok(Ok(chosen));
    }
    Ok(Ok(None))
}

pub(super) fn callers(ctx: &Ctx<'_>, listing: &mut Option<Listing>) -> Result<String, String> {
    let symbol = required_symbol("callers", ctx.args)?;
    if ctx.rel.is_some() && ctx.node.is_none() {
        return Ok(file_not_found("callers", ctx.norm_file, ctx.graph));
    }
    if let Some(miss) = unknown_qualified(ctx, &symbol) {
        return Ok(miss);
    }
    // `files` only selects the declaration anchors; callers are searched project-wide, in any language unless
    // `language` says otherwise.
    let lang = if let Some(rel) = &ctx.rel {
        let declared = find_hits_in_file(ctx.graph, rel, &symbol, ctx.language()).iter().any(|h| h.declaration_like);
        if !declared {
            return Ok(format!(
                "(no declaration named '{symbol}' found in the requested files)\n# These files select declaration anchors, not caller-search locations. Verify the declaration with mode:\"definition\" or grep."
            ));
        }
        ctx.language().map(str::to_string)
    } else {
        match scoped_call_context("callers", ctx, leaf_of(&symbol))? {
            Ok(lang) => lang,
            Err(text) => return Ok(text),
        }
    };
    let user_limit = ctx.args.user_limit();
    let depth = ctx.args.depth.map_or(1.0, |d| if d.is_finite() { d.floor() } else { 1.0 }).clamp(1.0, 5.0) as usize;
    let result = if depth > 1 {
        format_transitive_callers(
            ctx.graph,
            &symbol,
            TransitiveOptions {
                language: lang.as_deref(),
                depth,
                page_size: user_limit.unwrap_or(100),
                page: ctx.args.page.map_or(1, |p| p.max(1.0) as usize),
                scope: ctx.scope(),
            },
        )
    } else {
        format_callers(ctx.graph, &symbol, lang.as_deref(), ctx.scope(), user_limit.unwrap_or(LIST_CAP), page_number(ctx.args), listing)
    };
    if result.trim() != "(no callers)" {
        return Ok(result);
    }
    Ok(format!(
        "(no caller name matches found)\n# Searched indexed declaration files, recognized importers/re-export paths, and unresolved-import candidates within the query scope.\n# This does not establish that '{symbol}' is unused. Aliases, shadowing, namespace members, and non-call uses are not fully resolved; verify with grep/read."
    ))
}

pub(super) fn callees(ctx: &Ctx<'_>) -> Result<String, String> {
    let symbol = required_symbol("callees", ctx.args)?;
    if ctx.rel.is_some() && ctx.node.is_none() {
        return Ok(file_not_found("callees", ctx.norm_file, ctx.graph));
    }
    if let Some(miss) = unknown_qualified(ctx, &symbol) {
        return Ok(miss);
    }
    let hits: Vec<Hit> = match &ctx.rel {
        Some(rel) => find_hits_in_file(ctx.graph, rel, &symbol, ctx.language()),
        None => {
            let decls = find_declaration_hits(ctx.graph, &symbol, ctx.language());
            if !decls.is_empty() { decls } else { find_hits(ctx.graph, &symbol, ctx.language()) }
        }
    };
    let Some(decl) = hits.iter().find(|h| h.declaration_like).or(hits.first()) else {
        let scope_note = ctx.rel.as_ref().map(|r| format!(" file={r}")).unwrap_or_default();
        return Ok(format!("(no symbol matches in cwd={}{scope_note})", ctx.cwd_text()));
    };
    Ok(format_callees(ctx.graph, &decl.rel, &symbol, ctx.language(), decl.line))
}
