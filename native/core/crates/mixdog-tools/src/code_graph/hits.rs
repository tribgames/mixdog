//! Symbol hits: where a name is declared or mentioned, ranked, and the `definition` /
//! `name_search` answers built from them. Declarations come from the native symbol record
//! only; mentions are identifier nodes of the parse tree.

use std::cmp::Ordering;

use mixdog_graph::outline::identifier_hits;
use mixdog_graph_host::wire::SourceSpan;
use rayon::prelude::*;

use super::graph::{Graph, Node, Source};
use super::outline::{display_path, matching_path, parent_index};
use super::symbols::Sym;
use super::util::{head_chars, name_cmp};

#[derive(Clone, Debug)]
pub(super) struct Hit {
    pub rel: String,
    pub lang: &'static str,
    pub line: u32,
    pub col: u32,
    pub end_line: Option<u32>,
    pub declaration_like: bool,
    pub match_count: usize,
    pub content: String,
    /// True when `content` was deferred (index-time declaration hit with empty `sig`) and must be
    /// read from disk only if this hit's summary line is rendered.
    pub needs_content: bool,
    pub name_path: Option<String>,
    pub kind: Option<&'static str>,
    pub sig: Option<String>,
    pub exported: bool,
}

impl Hit {
    fn apply_facts(&mut self, sym: &Sym<'_>) {
        self.kind = Some(if sym.kind.is_empty() { "symbol" } else { sym.kind });
        let sig = sym.sig.trim();
        self.sig = (!sig.is_empty()).then(|| sig.to_string());
        self.exported = sym.exported;
    }

    pub fn location(&self) -> String {
        let col = if self.col == 0 { 1 } else { self.col };
        match self.end_line {
            Some(end) if end >= self.line => format!("{}:{}-{end}:{col}", self.rel, self.line),
            _ => format!("{}:{}:{col}", self.rel, self.line),
        }
    }

    /// `export class`, `function`: the marker the outline rows use.
    pub fn facts(&self) -> String {
        match self.kind {
            Some(kind) => format!("{}{kind}", if self.exported { "export " } else { "" }),
            None => String::new(),
        }
    }
}

fn is_type_declaration_rel(rel: &str) -> bool {
    let lower = rel.to_lowercase();
    [".d.ts", ".d.mts", ".d.cts"].iter().any(|e| lower.ends_with(e))
}

fn module_stem(rel: &str) -> String {
    let base = rel.rsplit('/').next().unwrap_or("");
    let lower = base.to_lowercase();
    for ext in [".d.ts", ".d.mts", ".d.cts"] {
        if let Some(stem) = lower.strip_suffix(ext) {
            return stem.to_string();
        }
    }
    for ext in [".mjs", ".cjs", ".js", ".jsx", ".mts", ".cts", ".ts", ".tsx"] {
        if let Some(stem) = lower.strip_suffix(ext) {
            return stem.to_string();
        }
    }
    lower
}

fn dir_of(rel: &str) -> String {
    rel.rfind('/').map_or("", |i| &rel[..i]).to_lowercase()
}

/// `.d.ts` next to the implementation it types.
pub(super) fn is_type_face_of(impl_rel: &str, type_rel: &str) -> bool {
    dir_of(impl_rel) == dir_of(type_rel) && module_stem(impl_rel) == module_stem(type_rel)
}

fn rel_rank(rel: &str) -> (bool, bool, usize) {
    (is_type_declaration_rel(rel), rel.starts_with("src/"), rel.split('/').count())
}

fn compare_rel_rank(a: &str, b: &str) -> Ordering {
    let (ta, sa, da) = rel_rank(a);
    let (tb, sb, db) = rel_rank(b);
    ta.cmp(&tb).then(sb.cmp(&sa)).then(da.cmp(&db))
}

pub(super) fn compare_hits(a: &Hit, b: &Hit) -> Ordering {
    b.declaration_like
        .cmp(&a.declaration_like)
        .then_with(|| compare_rel_rank(&a.rel, &b.rel))
        .then(b.match_count.cmp(&a.match_count))
        .then_with(|| name_cmp(&a.rel, &b.rel))
        .then(a.line.cmp(&b.line))
}

/// A native hit has fixed declaration and occurrence ranks. Rank its location before copying
/// paths and signatures into rendered hits.
pub(super) fn compare_native_declarations((a, a_sym): (&Node, Sym<'_>), (b, b_sym): (&Node, Sym<'_>)) -> Ordering {
    compare_rel_rank(&a.rel, &b.rel).then_with(|| name_cmp(&a.rel, &b.rel)).then(a_sym.start_line.cmp(&b_sym.start_line))
}

fn sorted(mut hits: Vec<Hit>) -> Vec<Hit> {
    hits.sort_by(compare_hits);
    hits
}

fn native_end_line(node: &Node, name: &str, decl_line: u32) -> Option<u32> {
    let mut exact = None;
    let mut nearest: Option<u32> = None;
    let mut nearest_dist = u32::MAX;
    for s in node.symbols.iter().filter(|s| s.name == name) {
        if s.start_line == decl_line && s.end_line >= decl_line {
            exact = Some(s.end_line);
        }
        let dist = s.start_line.abs_diff(decl_line);
        if dist < nearest_dist {
            nearest_dist = dist;
            nearest = (s.end_line >= s.start_line).then_some(s.end_line);
        }
    }
    exact.or(if nearest_dist <= 2 { nearest } else { None })
}

pub(super) fn native_hit(node: &Node, sym: &Sym<'_>) -> Option<Hit> {
    if sym.start_line < 1 {
        return None;
    }
    let mut hit = Hit {
        rel: node.rel.clone(),
        lang: node.lang,
        line: sym.start_line,
        col: sym.start_col.max(1),
        end_line: (sym.end_line >= sym.start_line).then_some(sym.end_line),
        declaration_like: true,
        match_count: 1,
        content: String::new(),
        needs_content: false,
        name_path: None,
        kind: None,
        sig: None,
        exported: false,
    };
    hit.apply_facts(sym);
    Some(hit)
}

/// Identifier occurrences of `name` in an already-loaded [`Source`], ascending.
pub(super) fn occurrences_in(source: &Source, scan: Option<mixdog_graph::scan_lang::ScanLang>, name: &str) -> Vec<(u32, u32)> {
    let Some(scan) = scan else {
        return Vec::new();
    };
    let mut hits = identifier_hits(source.text(), scan, name);
    hits.sort_unstable();
    hits
}

pub(super) fn hits_on_node(node: &Node, name: &str, out: &mut Vec<Hit>) {
    let natives: Vec<Sym<'_>> = node.symbols.iter().filter(|s| s.name == name).collect();
    if node.scan_lang.is_none() {
        out.extend(natives.iter().filter_map(|s| native_hit(node, s)));
        return;
    }
    let source = node.read();
    let spots = occurrences_in(&source, node.scan_lang, name);
    if spots.is_empty() {
        out.extend(natives.iter().filter_map(|s| native_hit(node, s)));
        return;
    }
    let lines = source.lines();
    let line_text = |l: u32| lines.get(l as usize - 1).map_or("", |s| s.trim());
    let decl_symbol = |line: u32| natives.iter().find(|s| s.start_line == line).copied();
    let mut declaration_like = false;
    let mut decl: Option<(u32, u32, Sym<'_>)> = None;
    for (line, col) in &spots {
        if let Some(sym) = decl_symbol(*line) {
            declaration_like = true;
            if decl.is_none() {
                decl = Some((*line, *col, sym));
            }
        }
    }
    let (first_line, first_col) = spots[0];
    let (line, col) = decl.map_or((first_line, first_col), |(l, c, _)| (l, c));
    let end_line = native_end_line(node, name, line).filter(|e| *e >= line);
    let mut hit = Hit {
        rel: node.rel.clone(),
        lang: node.lang,
        line,
        col,
        end_line,
        declaration_like,
        match_count: spots.len(),
        content: line_text(line).to_string(),
        needs_content: false,
        name_path: None,
        kind: None,
        sig: None,
        exported: false,
    };
    if let Some((_, _, sym)) = decl {
        hit.apply_facts(&sym);
    }
    out.push(hit);
}

/// Index-time declaration hits for `name` on `node` using stored `sym.decl_col` and
/// `node.ident_count_by_id(tok_id)` — zero disk reads, zero SHA-256, zero tree-sitter parses.
/// Matches `hits_on_node` filtered to `declaration_like` identically; leaves `content` deferred
/// unless a rendered hit has no `sig`.
fn declaration_hits_on_node_indexed(node: &Node, name: &str, tok_id: u32, out: &mut Vec<Hit>) {
    let natives: Vec<Sym<'_>> = node.symbols.iter().filter(|s| s.name == name).collect();
    if natives.is_empty() {
        return;
    }
    let ident_count = if node.scan_lang.is_none() { 0 } else { node.ident_count_by_id(tok_id) };
    if ident_count == 0 {
        out.extend(natives.iter().filter_map(|s| native_hit(node, s)));
        return;
    }
    let Some(sym) = natives.iter().copied().find(|s| s.decl_col != 0) else {
        return;
    };
    let line = sym.start_line;
    let col = sym.decl_col;
    let end_line = native_end_line(node, name, line).filter(|e| *e >= line);
    let mut hit = Hit {
        rel: node.rel.clone(),
        lang: node.lang,
        line,
        col,
        end_line,
        declaration_like: true,
        match_count: ident_count as usize,
        content: String::new(),
        needs_content: false,
        name_path: None,
        kind: None,
        sig: None,
        exported: false,
    };
    hit.apply_facts(&sym);
    hit.needs_content = hit.sig.is_none();
    out.push(hit);
}

/// The declarations of `leaf` on `node` whose name path matches `name_path`, each with that path.
fn path_hits_on_node(graph: &Graph, node: &Node, leaf: &str, name_path: &str, absolute: bool, hits: &mut Vec<Hit>) {
    let parents = parent_index(&node.symbols);
    for (i, sym) in node.symbols.iter().enumerate().filter(|(_, s)| s.name == leaf) {
        let Some(path) = matching_path(graph, node, &parents, i, name_path, absolute) else {
            continue;
        };
        if let Some(mut hit) = native_hit(node, &sym) {
            hit.needs_content = hit.sig.is_none();
            hit.name_path = Some(path);
            hits.push(hit);
        }
    }
}

/// Hits of `symbol` restricted to one file `rel`, avoiding scanning the rest of the graph.
pub(super) fn find_hits_in_file(graph: &Graph, rel: &str, symbol: &str, language: Option<&str>) -> Vec<Hit> {
    let clean = symbol.trim();
    if clean.is_empty() {
        return Vec::new();
    }
    let Some(node) = graph.node(rel) else {
        return Vec::new();
    };
    if language.is_some_and(|l| node.lang != l) {
        return Vec::new();
    }
    let name_path = clean.trim_matches('/');
    let leaf = name_path.rsplit('/').next().unwrap_or("");
    // Keep runtime token-lookup accounting consistent with `find_hits`.
    let tok_id = graph.token_id(leaf);
    let _ = graph.token_candidates(leaf, language).next();
    if !tok_id.is_some_and(|id| node.has_token_id(id)) {
        return Vec::new();
    }
    if clean.contains('/') {
        let mut hits = Vec::new();
        path_hits_on_node(graph, node, leaf, name_path, clean.starts_with('/'), &mut hits);
        return sorted(hits);
    }
    let mut hits = Vec::new();
    if let Some(id) = tok_id {
        declaration_hits_on_node_indexed(node, clean, id, &mut hits);
    }
    if hits.is_empty() {
        hits_on_node(node, clean, &mut hits);
    }
    sorted(hits)
}

/// Declaration hits of `symbol` across the graph via CSR `SymbolIndex` and index-time
/// `decl_col` + `token_counts` (zero disk reads and zero tree-sitter parses).
pub(super) fn find_declaration_hits(graph: &Graph, symbol: &str, language: Option<&str>) -> Vec<Hit> {
    let clean = symbol.trim();
    if clean.is_empty() {
        return Vec::new();
    }
    if clean.contains('/') {
        return find_hits(graph, clean, language);
    }
    let Some(tok_id) = graph.token_id(clean) else {
        // Keep runtime lookup accounting for casing hints even on misses.
        let _ = graph.token_candidates(clean, language).next();
        return Vec::new();
    };
    let _ = graph.token_candidates(clean, language).next();
    let mut hits = Vec::new();
    for node in graph.declaring_nodes(clean, language).filter(|n| n.has_token_id(tok_id)) {
        declaration_hits_on_node_indexed(node, clean, tok_id, &mut hits);
    }
    sorted(hits)
}

/// Hits of a name (or `a/b` name path) across the graph, best first.
pub(super) fn find_hits(graph: &Graph, symbol: &str, language: Option<&str>) -> Vec<Hit> {
    let clean = symbol.trim();
    if clean.is_empty() {
        return Vec::new();
    }
    let name_path = clean.trim_matches('/');
    let leaf = name_path.rsplit('/').next().unwrap_or("");
    if clean.contains('/') {
        let absolute = clean.starts_with('/');
        let tok_id = graph.token_id(leaf);
        let _ = graph.token_candidates(leaf, language).next();
        let Some(tok_id) = tok_id else {
            return Vec::new();
        };
        let mut hits = Vec::new();
        for node in graph.declaring_nodes(leaf, language).filter(|n| n.has_token_id(tok_id)) {
            path_hits_on_node(graph, node, leaf, name_path, absolute, &mut hits);
        }
        return sorted(hits);
    }
    let of = |node: &&Node| {
        let mut hits = Vec::new();
        hits_on_node(node, clean, &mut hits);
        hits
    };
    let carrying: Vec<&Node> = graph.token_candidates(clean, language).collect();
    let hits = if carrying.len() > 1 && !super::graph::has_forced_mismatches() {
        carrying.par_iter().flat_map_iter(of).collect()
    } else {
        carrying.iter().flat_map(of).collect()
    };
    sorted(hits)
}

/// The declaration a callee name resolves to: the same file's, then an imported file's,
/// else the best-ranked in the same language.
pub(super) fn callee_declaration(graph: &Graph, name: &str, language: Option<&str>, prefer_rel: &str) -> Option<Hit> {
    let caller_idx = graph.node_index(prefer_rel);
    let caller = caller_idx.map(|idx| &graph.nodes[idx]);
    let effective_lang = language.or_else(|| caller.map(|n| n.lang));
    let clean = name.trim();
    if clean.is_empty() || clean.contains('/') {
        return pick_declaration(&find_hits(graph, name, effective_lang), Some(prefer_rel));
    }
    let best = |hits: &[Hit]| hits.iter().min_by(|a, b| compare_hits(a, b)).cloned();
    let Some(tok_id) = graph.token_id(clean) else {
        let _ = graph.token_candidates(clean, effective_lang).next();
        return None;
    };
    let _ = graph.token_candidates(clean, effective_lang).next();
    let decl_hits_of = |node: &Node| {
        let mut hits = Vec::new();
        declaration_hits_on_node_indexed(node, clean, tok_id, &mut hits);
        hits
    };
    let mut declaring: Vec<&Node> = graph.declaring_nodes(clean, effective_lang).filter(|n| n.has_token_id(tok_id)).collect();
    if let Some(node) = declaring.iter().find(|n| n.rel == prefer_rel) {
        let own = decl_hits_of(node);
        if !own.is_empty() {
            return best(&own);
        }
    }
    if let Some(caller_idx) = caller_idx {
        let caller_imports = graph.import_indices_of(caller_idx);
        if !caller_imports.is_empty() {
            let direct: Vec<&Node> =
                declaring.iter().copied().filter(|n| graph.node_index(&n.rel).is_some_and(|di| caller_imports.contains(&(di as u32)))).collect();
            if !direct.is_empty() {
                let hits: Vec<Hit> = direct.iter().flat_map(|node| decl_hits_of(node)).collect();
                if !hits.is_empty() {
                    return best(&hits);
                }
            }
            // One re-export hop (e.g. Rust `mod.rs` or JS barrel): prefer a declaration imported by one of the caller's imports.
            let transitive: Vec<&Node> = declaring
                .iter()
                .copied()
                .filter(|n| {
                    graph.node_index(&n.rel).is_some_and(|di| {
                        let di = di as u32;
                        caller_imports.iter().any(|&imp| graph.import_indices_of(imp as usize).contains(&di))
                    })
                })
                .collect();
            if !transitive.is_empty() {
                let hits: Vec<Hit> = transitive.iter().flat_map(|node| decl_hits_of(node)).collect();
                if !hits.is_empty() {
                    return best(&hits);
                }
            }
        }
    }
    declaring.sort_by(|a, b| compare_rel_rank(&a.rel, &b.rel));
    for ranked in declaring.chunk_by(|a, b| compare_rel_rank(&a.rel, &b.rel).is_eq()) {
        let hits: Vec<Hit> = ranked.iter().flat_map(|node| decl_hits_of(node)).collect();
        if !hits.is_empty() {
            return best(&hits);
        }
    }
    // Fallback only when every declaring node had `decl_col == 0` (multi-line header): return best mention.
    let mut mentions: Vec<Hit> = Vec::new();
    for node in declaring {
        hits_on_node(node, clean, &mut mentions);
    }
    best(&mentions)
}

pub(super) fn pick_declaration(hits: &[Hit], prefer_rel: Option<&str>) -> Option<Hit> {
    if let Some(prefer) = prefer_rel
        && let Some(h) = hits.iter().find(|h| h.rel == prefer && h.declaration_like)
    {
        return Some(h.clone());
    }
    // compare_hits puts declarations first; min_by, like the stable sort, keeps the first tie.
    hits.iter().min_by(|a, b| compare_hits(a, b)).cloned()
}

/// Declaration body with line numbers.
pub(super) fn format_body(text: &str, start_line: u32, end_line: u32) -> String {
    let all: Vec<&str> = text.split('\n').collect();
    let start = start_line.max(1) as usize;
    let end = (end_line as usize).max(start).min(all.len());
    (start..=end).filter_map(|n| all.get(n - 1).map(|l| format!("{n}\t{l}"))).collect::<Vec<_>>().join("\n")
}

/// End line of a brace-delimited declaration found by indentation, when the record has none.
fn infer_span_end(all: &[&str], start_line: u32) -> Option<u32> {
    let decl = all.get(start_line as usize - 1)?;
    let trimmed = decl.trim_end();
    let opener = trimmed.chars().last().filter(|c| matches!(c, '{' | '(' | '['))?;
    let indent = |s: &str| s.len() - s.trim_start_matches([' ', '\t']).len();
    let closer = |c: char| match c {
        '{' => '}',
        '(' => ')',
        _ => ']',
    };
    let decl_indent = indent(decl);
    let last = all.len().min(start_line as usize - 1 + 400);
    let mut expected = closer(opener);
    for (i, line) in all.iter().enumerate().take(last).skip(start_line as usize) {
        let first = line.trim_start_matches([' ', '\t']).chars().next();
        let Some(first) = first.filter(|c| matches!(c, '}' | ')' | ']')) else {
            continue;
        };
        if indent(line) > decl_indent || first != expected {
            continue;
        }
        let tail = line.trim_end();
        if let Some(reopen) = tail.chars().last().filter(|c| matches!(c, '{' | '(' | '['))
            && indent(line) == decl_indent
        {
            expected = closer(reopen);
            continue;
        }
        return Some(i as u32 + 1);
    }
    None
}

fn summary_for(graph: &Graph, hit: &Hit) -> String {
    if let Some(sig) = &hit.sig {
        return sig.clone();
    }
    if !hit.content.is_empty() {
        return head_chars(&hit.content, 100).to_string();
    }
    if hit.needs_content
        && let Some(node) = graph.node(&hit.rel)
    {
        let source = node.read();
        let line_text = source.lines().get(hit.line.saturating_sub(1) as usize).map_or("", |s| s.trim());
        return head_chars(line_text, 100).to_string();
    }
    String::new()
}

/// A declaration reachable from the requested scope but outside it.
pub(super) struct Outside {
    pub rel: String,
    pub line: u32,
    pub lang: String,
    pub facts: String,
}

fn format_outside(o: &Outside) -> String {
    if o.line == 0 {
        return format!("{} (resolved from the import specifier)", o.rel);
    }
    let facts: Vec<&str> = [o.lang.as_str(), o.facts.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
    let facts = if facts.is_empty() { String::new() } else { format!(" ({})", facts.join(", ")) };
    format!("{}:{}{facts}", o.rel, o.line)
}

/// The declaration a scoped query points at but the scope excludes: first the module the
/// scope's files import it from, then any other declaration the graph knows.
pub(super) fn declaration_outside_scope(graph: &Graph, symbol: &str, language: Option<&str>, file_rel: &str) -> Option<Outside> {
    if let Some(node_idx) = graph.node_index(file_rel) {
        for &target_idx in graph.import_indices_of(node_idx) {
            let known = &graph.nodes[target_idx as usize];
            if let Some(sym) = known.symbols.iter().find(|s| s.name == symbol) {
                let hit = native_hit(known, &sym)?;
                return Some(Outside { rel: known.rel.clone(), line: sym.start_line, lang: known.lang.to_string(), facts: hit.facts() });
            }
        }
    }
    find_declaration_hits(graph, symbol, language).into_iter().find(|h| h.declaration_like && h.rel != file_rel).map(|h| Outside {
        facts: h.facts(),
        rel: h.rel,
        line: h.line,
        lang: h.lang.to_string(),
    })
}

pub(super) struct FindOptions<'a> {
    pub language: Option<&'a str>,
    pub limit: usize,
    /// True when the caller fixed `limit` internally (e.g. `references` declaration header), so raising `limit` has no effect.
    pub fixed_limit: bool,
    pub file_rel: Option<&'a str>,
    pub body: Option<&'a mut Vec<SourceSpan>>,
    pub check_outside: bool,
    /// Set when the answer needs project-wide graph state (outside-scope declarations, full node count, or casing hints).
    pub needs_full_graph: Option<&'a std::cell::Cell<bool>>,
    /// Shown as `# scope: cwd=…` when the answer's root differs from the caller's.
    pub scope_note: Option<String>,
}

fn no_symbol_matches(graph: &Graph, symbol: &str, cwd: &str, opts: &FindOptions<'_>, outside_line: String) -> String {
    let mut lines = vec![format!("(no symbol matches in cwd={cwd}{})", opts.file_rel.map(|f| format!(" file={f}")).unwrap_or_default())];
    lines.push(format!("graph: nodes={}{}", graph.nodes.len(), opts.language.map(|l| format!(", language={l}")).unwrap_or_default()));
    let variants = graph.casing_variants(symbol);
    if !variants.is_empty() {
        lines.push(format!("hint: indexed under different casing: {}", variants.join(", ")));
    }
    lines.extend(owner_candidates(graph, symbol, opts.language));
    if !outside_line.is_empty() {
        lines.push(outside_line);
    }
    lines.join("\n")
}

/// The name a `Type/method` path declares; the name itself when it has no owner.
pub(super) fn leaf_of(symbol: &str) -> &str {
    symbol.trim().trim_matches('/').rsplit('/').next().unwrap_or("")
}

/// For an owner-qualified name (`Type/method`) that no declaration carries: the declarations of its last segment, each with
/// its owner and place, so the miss names what does exist. Nothing for a plain name, a segment declared nowhere, or a path
/// that is declared, only outside the requested files.
fn owner_candidates(graph: &Graph, symbol: &str, language: Option<&str>) -> Option<String> {
    const SHOWN: usize = 10;
    let leaf = leaf_of(symbol);
    let asked = symbol.trim().trim_matches('/');
    if leaf.is_empty() || leaf == asked {
        return None;
    }
    let mut found: Vec<(String, Hit)> = Vec::new();
    for node in graph.declaring_nodes(leaf, language) {
        let parents = parent_index(&node.symbols);
        for (i, sym) in node.symbols.iter().enumerate().filter(|(_, s)| s.name == leaf) {
            if matching_path(graph, node, &parents, i, asked, false).is_some() {
                return None;
            }
            if let Some(hit) = native_hit(node, &sym) {
                found.push((display_path(graph, node, &parents, i), hit));
            }
        }
    }
    if found.is_empty() {
        return None;
    }
    found.sort_by(|a, b| compare_hits(&a.1, &b.1));
    let owner_of = |path: &str| path.strip_suffix(leaf).and_then(|p| p.strip_suffix('/')).filter(|o| !o.is_empty()).unwrap_or("(none)").to_owned();
    let mut lines = vec![format!("# no declaration has the path '{asked}', but '{leaf}' is declared {} time(s); its owners:", found.len())];
    lines.extend(found.iter().take(SHOWN).map(|(path, hit)| format!("owner={}\t{}:{}", owner_of(path), hit.rel, hit.line)));
    if found.len() > SHOWN {
        lines.push(format!("... +{} more", found.len() - SHOWN));
    }
    Some(lines.join("\n"))
}

fn best_declaration_lines(graph: &Graph, primary: &Hit, body: Option<&mut Vec<SourceSpan>>, lines: &mut Vec<String>) {
    lines.push("# best declaration candidate".to_string());
    let name_path = primary.name_path.as_ref().map(|p| format!(", path={p}")).unwrap_or_default();
    let facts = primary.facts();
    lines.push(format!(
        "{} ({}{}, matches={}{name_path})",
        primary.location(),
        primary.lang,
        if facts.is_empty() { String::new() } else { format!(", {facts}") },
        primary.match_count
    ));
    if let Some(spans) = body
        && let Some((node, source)) = graph.node(&primary.rel).map(|node| (node, node.read())).filter(|(_, s)| !s.text().is_empty())
    {
        let all_lines: Vec<&str> = source.text().split('\n').collect();
        let start = primary.line.max(1);
        let end = primary.end_line.filter(|e| *e >= start).or_else(|| infer_span_end(&all_lines, start)).unwrap_or(start);
        let text = format_body(source.text(), start, end);
        let first = lines.iter().map(|line| line.split('\n').count()).sum::<usize>();
        spans.push(SourceSpan { path: graph.root().join(&primary.rel), raw: node.digest, rows: first..first + text.lines().count() });
        lines.push(text);
        return;
    }
    let text = summary_for(graph, primary);
    if !text.is_empty() {
        lines.push(format!("{}{text}", if primary.sig.is_some() { "signature: " } else { "" }));
    }
}

pub(super) fn definition_across_graph(graph: &Graph, symbol: &str, cwd: &str, opts: FindOptions<'_>) -> String {
    // Fast path: when scoped to one file, only inspect that file; when unscoped, check declaring
    // files via CSR `SymbolIndex` first so non-declaring mention files are never read or parsed
    // when at least one declaration exists.
    let (all, has_multiple_hits): (Vec<Hit>, bool) = if let Some(file_rel) = opts.file_rel {
        let file_hits = find_hits_in_file(graph, file_rel, symbol, opts.language);
        let multi = file_hits.len() > 1;
        (file_hits, multi)
    } else {
        let decls = find_declaration_hits(graph, symbol, opts.language);
        if !decls.is_empty() {
            let multi = if decls.len() > 1 {
                true
            } else if opts.scope_note.is_some() {
                // Only needed for `# scope: cwd=...`: check whether any other candidate file has a hit.
                let only_rel = decls[0].rel.as_str();
                let clean = symbol.trim();
                !clean.contains('/') && graph.token_candidates(clean, opts.language).any(|n| n.rel != only_rel)
            } else {
                false
            };
            (decls, multi)
        } else {
            let all = find_hits(graph, symbol, opts.language);
            let multi = all.len() > 1;
            (all, multi)
        }
    };
    let hits: Vec<&Hit> = all.iter().collect();
    let outside_line = || -> String {
        if !opts.check_outside {
            return String::new();
        }
        let Some(file_rel) = opts.file_rel else {
            return String::new();
        };
        declaration_outside_scope(graph, symbol, opts.language, file_rel)
            .map(|o| format!("declared outside the requested files: {}", format_outside(&o)))
            .unwrap_or_default()
    };
    if hits.is_empty() {
        if let Some(flag) = opts.needs_full_graph {
            flag.set(true);
        }
        return no_symbol_matches(graph, symbol, cwd, &opts, outside_line());
    }
    let top: Vec<&Hit> = hits.iter().take(opts.limit.max(1)).copied().collect();
    let primary = top[0];
    let decl_hits: Vec<&Hit> = hits.iter().filter(|h| h.declaration_like).copied().collect();
    let impl_decls: Vec<&Hit> = decl_hits.iter().filter(|h| !is_type_declaration_rel(&h.rel)).copied().collect();
    let type_faces: Vec<&Hit> =
        decl_hits.iter().filter(|h| is_type_declaration_rel(&h.rel) && impl_decls.iter().any(|i| is_type_face_of(&i.rel, &h.rel))).copied().collect();
    let rivals: Vec<&Hit> = decl_hits.iter().filter(|h| !type_faces.iter().any(|t| std::ptr::eq(*t, **h))).copied().collect();
    let decl_count = rivals.len();
    let mut lines: Vec<String> = Vec::new();
    if decl_count > 1 {
        lines.push(format!("⚠ {decl_count} declarations found — verify which one you intend"));
        lines.push(String::new());
    }
    if primary.declaration_like && decl_count <= 1 {
        best_declaration_lines(graph, primary, opts.body, &mut lines);
    }
    let candidates: Vec<&Hit> = if decl_count > 1 {
        rivals.iter().take(opts.limit.max(1)).copied().collect()
    } else if !primary.declaration_like {
        top.iter().filter(|h| !type_faces.iter().any(|t| std::ptr::eq(*t, **h))).copied().collect()
    } else {
        Vec::new()
    };
    if !candidates.is_empty() && has_multiple_hits {
        if lines.last().is_some_and(|l| !l.is_empty()) {
            lines.push(String::new());
        }
        lines.push("# candidates".to_string());
    }
    for (idx, hit) in candidates.iter().enumerate() {
        let kind = if hit.declaration_like { "decl" } else { "ref" };
        let facts = hit.facts();
        let detail = if decl_count > 1 { hit.sig.clone().unwrap_or_default() } else { summary_for(graph, hit) };
        let suffix = if detail.is_empty() { String::new() } else { format!(" — {detail}") };
        let path = hit.name_path.as_ref().map(|p| format!(" path={p}")).unwrap_or_default();
        let number = if has_multiple_hits { format!("{}. ", idx + 1) } else { String::new() };
        lines.push(format!(
            "{number}{} [{kind}{}, {}, matches={}]{path}{suffix}",
            hit.location(),
            if facts.is_empty() { String::new() } else { format!(", {facts}") },
            hit.lang,
            hit.match_count
        ));
    }
    if decl_count > 1 && decl_count > candidates.len() {
        let advice = if opts.fixed_limit { "pass files, or use mode:\"definition\"" } else { "pass files or raise limit" };
        lines.push(format!("  ... {} more declarations; {advice}", decl_count - candidates.len()));
    }
    for hit in type_faces.iter().take(3) {
        let detail = summary_for(graph, hit);
        lines.push(format!("type declaration: {} [{}]{}", hit.location(), hit.lang, if detail.is_empty() { String::new() } else { format!(" — {detail}") }));
    }
    if decl_count == 0 {
        if let Some(flag) = opts.needs_full_graph {
            flag.set(true);
        }
        let outside_line = outside_line();
        lines.push(String::new());
        lines.push(if outside_line.is_empty() {
            format!("(mentions only; no indexed declaration — all {} hits are references)", hits.len())
        } else {
            format!("{outside_line}\n(the {} hit(s) in the requested scope are imports/references)", hits.len())
        });
    }
    if has_multiple_hits && let Some(note) = opts.scope_note {
        lines.push(format!("\n# scope: cwd={note}"));
    }
    lines.join("\n")
}

/// `(no references)` / `(no callers)` answered with whether the name exists at all.
pub(super) fn augment_no_hit(result: String, empty_token: &str, graph: &Graph, cwd: &str, symbol: &str) -> String {
    if result.trim() != empty_token {
        return result;
    }
    let decls = find_declaration_hits(graph, symbol, None);
    let first = decls.into_iter().next().or_else(|| find_hits(graph, symbol, None).into_iter().next());
    match first {
        Some(decl) => format!(
            "{empty_token}\n# '{symbol}' is declared ({}); no matches were found in the searched scope. This does not establish that it is unused; verify with grep/read.",
            decl.location()
        ),
        None => format!(
            "{empty_token}\n# '{symbol}' not present in graph rooted at {cwd} ({} files indexed). If it should exist, the target is likely outside this cwd — pass an explicit 'cwd' (repo root) or 'files' anchor, or switch Project with the session tool (set-project).",
            graph.nodes.len()
        ),
    }
}
