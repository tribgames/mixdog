//! Outline rows and the containment tree of a file's symbol record.
//!
//! Row grammar (fixed for every language): `{indent}[export ]{kind} {name} (L{start}[-{end}])[  {sig}]`.

use super::exports::resolve_specs;
use super::graph::{Graph, Node};
use super::symbols::{Sym, Symbols};
use super::util::one_line;

const DEPTH_MAX: usize = 16;
/// Kinds that name a type an `impl` block can be for.
const TYPE_KINDS: [&str; 6] = ["class", "struct", "enum", "trait", "type", "interface"];

fn range_contains(outer: &Sym<'_>, inner: &Sym<'_>) -> bool {
    if outer.start_line > inner.start_line || outer.end_line < inner.end_line {
        return false;
    }
    if outer.start_line == inner.start_line && outer.end_line == inner.end_line {
        return outer.start_col < inner.start_col;
    }
    true
}

/// For each symbol, the symbol that owns it. `parent` names the owner; a file that declares
/// the name several times is disambiguated by span. Nothing is guessed from spans alone.
pub(super) fn parent_index(symbols: &Symbols) -> Vec<Option<usize>> {
    let mut by_name: Option<std::collections::HashMap<&str, Vec<usize>>> = None;
    if symbols.len() > 16 {
        let mut map: std::collections::HashMap<&str, Vec<usize>> = std::collections::HashMap::with_capacity(symbols.len());
        for (j, s) in symbols.iter().enumerate() {
            map.entry(s.name).or_default().push(j);
        }
        by_name = Some(map);
    }
    symbols
        .iter()
        .enumerate()
        .map(|(i, symbol)| {
            if symbol.parent.is_empty() {
                return None;
            }
            let mut owner: Option<usize> = None;
            let mut match_count = 0usize;
            let mut sole_match = None;
            let mut consider = |c: usize| {
                if c == i {
                    return;
                }
                match_count += 1;
                sole_match = Some(c);
                if !range_contains(&symbols.get(c), &symbol) {
                    return;
                }
                if owner.is_none_or(|o| symbols.get(c).start_line > symbols.get(o).start_line) {
                    owner = Some(c);
                }
            };
            if let Some(map) = &by_name {
                if let Some(list) = map.get(symbol.parent) {
                    for &c in list {
                        consider(c);
                    }
                }
            } else {
                for (j, s) in symbols.iter().enumerate() {
                    if s.name == symbol.parent {
                        consider(j);
                    }
                }
            }
            if owner.is_none() && match_count == 1 {
                owner = sole_match;
            }
            owner
        })
        .collect()
}

/// Owners from the outermost down to (not including) `idx`.
pub(super) fn ancestors(parents: &[Option<usize>], idx: usize) -> Vec<usize> {
    let mut chain = Vec::new();
    let mut seen = vec![idx];
    let mut current = parents[idx];
    while let Some(c) = current {
        if seen.contains(&c) || chain.len() >= DEPTH_MAX {
            break;
        }
        chain.insert(0, c);
        seen.push(c);
        current = parents[c];
    }
    chain
}

/// `Outer/inner` path of a symbol: the symbols that enclose it in the file.
fn symbol_path(node: &Node, parents: &[Option<usize>], idx: usize) -> String {
    ancestors(parents, idx).into_iter().chain(std::iter::once(idx)).map(|i| node.symbols.get(i).name).collect::<Vec<_>>().join("/")
}

/// The declaration of the type an `impl` member belongs to.
pub(super) struct OwnerType<'g> {
    pub node: &'g Node,
    pub idx: usize,
    /// The type's path in its file.
    pub path: String,
}

/// The type `name` of `node` whose path in the file `fits`, the deepest when several do. `parents` is the file's
/// containment index when the caller holds it; otherwise it is built only for a file that declares such a type.
fn type_in<'g>(node: &'g Node, parents: Option<&[Option<usize>]>, name: &str, fits: impl Fn(&str) -> bool) -> Option<OwnerType<'g>> {
    let mut types = node.symbols.iter().enumerate().filter(|(_, s)| s.name == name && TYPE_KINDS.contains(&s.kind)).map(|(idx, _)| idx).peekable();
    types.peek()?;
    let built;
    let parents = match parents {
        Some(parents) => parents,
        None => {
            built = parent_index(&node.symbols);
            built.as_slice()
        }
    };
    types
        .map(|idx| (idx, symbol_path(node, parents, idx)))
        .filter(|(_, path)| fits(path.as_str()))
        .max_by_key(|(_, path)| path.len())
        .map(|(idx, path)| OwnerType { node, idx, path })
}

/// The declaration of the type an `impl` member's owner names, its path as written resolved the way Rust resolves it:
/// within the file from the symbols around the `impl`, else through the graph's import resolver — the module file a
/// qualified path names (this file when it names no other), or for a lone name the one imported file declaring it at
/// its top level. `None` for a symbol with no owner and for a type the graph does not declare.
pub(super) fn owner_type<'g>(graph: &'g Graph, node: &'g Node, parents: &[Option<usize>], idx: usize) -> Option<OwnerType<'g>> {
    let owner = node.symbols.get(idx).owner;
    if owner.is_empty() {
        return None;
    }
    let segments: Vec<&str> = owner.split("::").collect();
    if let Some(found) = lexical_owner_type(node, parents, idx, &segments) {
        return Some(found);
    }
    let names: Vec<&str> = segments.iter().copied().filter(|s| !matches!(*s, "" | "crate" | "self" | "super")).collect();
    let name = *names.last()?;
    if segments.len() == 1 {
        let mut declaring = graph
            .node_index(&node.rel)
            .into_iter()
            .flat_map(|at| graph.import_indices_of(at).iter().copied())
            .map(|imp_idx| &graph.nodes[imp_idx as usize])
            .filter_map(|file| type_in(file, None, name, |path| path == name));
        let found = declaring.next()?;
        return declaring.next().is_none().then_some(found);
    }
    let written = names.join("/");
    let fits = |path: &str| written == path || written.ends_with(&format!("/{path}"));
    let files = resolve_specs(graph, node, &[owner]).pop().unwrap_or_default();
    if files.is_empty() {
        // The resolver never names the file itself, which a path from the crate root may name.
        return type_in(node, Some(parents), name, fits);
    }
    files.iter().filter_map(|rel| graph.node(rel)).find_map(|file| type_in(file, None, name, fits))
}

/// The type an owner path names inside the file, from the symbols enclosing the `impl`: a plain path from the innermost
/// of them out to the enclosing module, `self::` in that module, `super::` in the module above it. `None` once the path
/// leaves the file (`crate::`, `::`, or `super::` past the file's own module) or names no type here.
fn lexical_owner_type<'g>(node: &'g Node, parents: &[Option<usize>], idx: usize, segments: &[&str]) -> Option<OwnerType<'g>> {
    let chain = ancestors(parents, idx);
    // How many enclosing symbols, among the outermost `len`, reach down to the innermost module there.
    let module_end = |len: usize| chain[..len].iter().rposition(|&at| node.symbols.get(at).kind == "module").map_or(0, |at| at + 1);
    let mut rest = segments;
    let mut fixed = None;
    if rest.first() == Some(&"self") {
        rest = &rest[1..];
        fixed = Some(module_end(chain.len()));
    }
    while rest.first() == Some(&"super") {
        let here = fixed.unwrap_or_else(|| module_end(chain.len()));
        if here == 0 {
            return None;
        }
        fixed = Some(module_end(here - 1));
        rest = &rest[1..];
    }
    let name = *rest.last()?;
    if rest.iter().any(|s| matches!(*s, "" | "crate" | "self" | "super")) {
        return None;
    }
    let scopes = match fixed {
        Some(len) => len..=len,
        None => module_end(chain.len())..=chain.len(),
    };
    scopes.rev().find_map(|len| {
        let path = chain[..len].iter().map(|&at| node.symbols.get(at).name).chain(rest.iter().copied()).collect::<Vec<_>>().join("/");
        type_in(node, Some(parents), name, |found| found == path)
    })
}

/// The path an owner the graph declares no type for reads as: the enclosing symbols, then the type path as written
/// (`crate::` and `::` restart at the top, `super::` steps out, `self::` stays), then the name.
fn written_path(node: &Node, parents: &[Option<usize>], idx: usize) -> String {
    let symbol = node.symbols.get(idx);
    let mut segments: Vec<&str> = ancestors(parents, idx).into_iter().map(|i| node.symbols.get(i).name).collect();
    for segment in symbol.owner.split("::") {
        match segment {
            "" | "crate" => segments.clear(),
            "self" => {}
            "super" => {
                segments.pop();
            }
            name => segments.push(name),
        }
    }
    segments.push(symbol.name);
    segments.join("/")
}

/// The path a symbol is shown and matched by: an `impl` member's is its type's path in that type's file, then its name
/// (the owner path as written when the graph declares no such type); any other symbol's is the symbols enclosing it.
pub(super) fn display_path(graph: &Graph, node: &Node, parents: &[Option<usize>], idx: usize) -> String {
    let symbol = node.symbols.get(idx);
    if symbol.owner.is_empty() {
        return symbol_path(node, parents, idx);
    }
    match owner_type(graph, node, parents, idx) {
        Some(owner) => format!("{}/{}", owner.path, symbol.name),
        None => written_path(node, parents, idx),
    }
}

/// The path of the symbol that `name_path` names, by its display path or its enclosing symbols: equal, or (unless
/// `absolute`) a `/`-bounded suffix.
pub(super) fn matching_path(graph: &Graph, node: &Node, parents: &[Option<usize>], idx: usize, name_path: &str, absolute: bool) -> Option<String> {
    let suffix = format!("/{name_path}");
    let fits = |path: &String| path == name_path || (!absolute && path.ends_with(&suffix));
    let shown = Some(display_path(graph, node, parents, idx)).filter(fits);
    if shown.is_some() || node.symbols.get(idx).owner.is_empty() {
        return shown;
    }
    Some(symbol_path(node, parents, idx)).filter(fits)
}

/// The `impl` members of `node` whose owner is its type `type_idx`, wherever in the file their `impl` blocks sit.
pub(super) fn impl_members(graph: &Graph, node: &Node, parents: &[Option<usize>], type_idx: usize) -> Vec<usize> {
    let type_name = node.symbols.get(type_idx).name;
    (0..node.symbols.len())
        .filter(|&i| node.symbols.get(i).owner.rsplit("::").next() == Some(type_name))
        .filter(|&i| owner_type(graph, node, parents, i).is_some_and(|owner| owner.node.rel == node.rel && owner.idx == type_idx))
        .collect()
}

pub(super) fn row_label(symbol: &Sym<'_>) -> String {
    let start = symbol.start_line;
    let range = if symbol.end_line > start { format!("{start}-{}", symbol.end_line) } else { start.to_string() };
    let kind = if symbol.kind.is_empty() { "symbol" } else { symbol.kind };
    let name = one_line(symbol.name);
    let sig = one_line(symbol.sig);
    let redundant = sig.is_empty() || sig == name || sig == format!("{kind} {name}");
    format!("{}{kind} {name} (L{range}){}", if symbol.exported { "export " } else { "" }, if redundant { String::new() } else { format!("  {sig}") })
}

/// Rows ordered by (line, column). `depth` drops rows nested deeper; `cap` bounds the count
/// and announces the cut.
pub(super) fn outline_rows(node: &Node, depth: Option<f64>, cap: usize) -> Vec<String> {
    let parents = parent_index(&node.symbols);
    let max_depth = depth.map(|d| {
        let n = if d.is_finite() { d.floor() } else { 0.0 };
        n.clamp(0.0, 5.0) as usize
    });
    let mut rows: Vec<(usize, Sym<'_>, usize)> = node
        .symbols
        .iter()
        .enumerate()
        .filter(|(_, s)| !s.name.is_empty() && s.start_line >= 1)
        .map(|(i, s)| (i, s, ancestors(&parents, i).len()))
        .filter(|(_, _, level)| max_depth.is_none_or(|m| *level <= m))
        .collect();
    rows.sort_by_key(|(_, s, _)| (s.start_line, s.start_col));
    let lines: Vec<String> = rows.iter().map(|(_, s, level)| format!("{}{}", "  ".repeat(*level), row_label(s))).collect();
    if cap > 0 && lines.len() > cap {
        let more = lines.len() - cap;
        let mut kept: Vec<String> = lines.into_iter().take(cap).collect();
        kept.push(format!("… +{more} more (mode:outline for the full outline)"));
        return kept;
    }
    lines
}
