//! Which files expose a declared name, and under which names: the declaring files plus every module that
//! re-exports it through JS/TS `export * from` / `export { name as alias } from` or Rust `pub use`
//! bindings, followed to a fixed point (a cycle of barrels ends when no new (file, name) pair appears).

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use mixdog_graph::resolve::{ImportRecord, resolve_record_imports};
use regex::Regex;

use super::graph::{Graph, Node};

/// What a re-export statement passes on.
#[derive(Clone)]
enum Passes {
    /// `export * from` or `pub use foo::*;`: every name.
    All,
    /// `export { imported as exported } from` or `pub use foo::{imported as exported};`.
    Named(Box<[(Box<str>, Box<str>)]>),
}

struct ReExport {
    spec: String,
    passes: Passes,
}

type ResolvedReExports = Arc<[(Box<[Box<str>]>, Passes)]>;
type ExposedKey = (Vec<String>, String);
pub(super) type ExposedFiles = HashMap<String, HashSet<String>>;

fn resolved_reexports_bytes(resolved: &ResolvedReExports) -> u64 {
    let mut bytes = 16u64 + std::mem::size_of_val(&**resolved) as u64;
    for (targets, passes) in resolved.iter() {
        bytes += std::mem::size_of_val(&**targets) as u64;
        for t in targets.iter() {
            bytes += t.len() as u64;
        }
        if let Passes::Named(pairs) = passes {
            bytes += std::mem::size_of_val(&**pairs) as u64;
            for (imp, exp) in pairs.iter() {
                bytes += (imp.len() + exp.len()) as u64;
            }
        }
    }
    bytes
}

fn exposed_entry_bytes(key: &ExposedKey, value: &ExposedFiles) -> u64 {
    let key_bytes = (std::mem::size_of::<(ExposedKey, Arc<ExposedFiles>)>()
        + 1
        + key.0.capacity() * std::mem::size_of::<String>()
        + key.0.iter().map(String::capacity).sum::<usize>()
        + key.1.capacity()) as u64;
    let map_bytes = (16
        + std::mem::size_of::<ExposedFiles>()
        + value.capacity() * (std::mem::size_of::<(String, HashSet<String>)>() + 1)
        + value
            .iter()
            .map(|(k, set)| k.capacity() + set.capacity() * (std::mem::size_of::<String>() + 1) + set.iter().map(String::capacity).sum::<usize>())
            .sum::<usize>()) as u64;
    key_bytes + map_bytes
}

/// Per-generation cache of parsed/resolved barrel re-exports and fixed-point `exposing_files`
/// results. Lives on [`Graph`], so a new generation starts clean, and reports its live heap bytes
/// so cache admission and budget pruning can account for and clear it under memory pressure.
#[derive(Default)]
pub(super) struct ExposingCache {
    forwarding: Mutex<HashMap<Box<str>, ResolvedReExports>>,
    exposed: Mutex<HashMap<ExposedKey, Arc<ExposedFiles>>>,
    bytes: AtomicU64,
}

impl ExposingCache {
    pub(super) fn heap_bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }

    /// Drops cached barrel resolutions and query results so rebuildable re-export state yields
    /// its memory when the graph cache approaches its heap budget.
    pub(super) fn clear(&self) {
        let mut forwarding = self.forwarding.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut exposed = self.exposed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        forwarding.clear();
        forwarding.shrink_to_fit();
        exposed.clear();
        exposed.shrink_to_fit();
        self.bytes.store(0, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(super) fn cached_queries(&self) -> usize {
        self.exposed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).len()
    }
}

static STAR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"\bexport\s+\*\s*(as\s+[A-Za-z_$][\w$]*\s+)?from\s*['"]([^'"\n]+)['"]"#).expect("a fixed pattern"));
static NAMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"\bexport\s+(?:type\s+)?\{([^}]*)\}\s*from\s*['"]([^'"\n]+)['"]"#).expect("a fixed pattern"));
static RUST_PUB_USE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\s*pub(?:\s*\([^)]*\))?\s+use\s+([^;]+);").expect("a fixed pattern"));

fn strip_rust_line_comments(raw: &str) -> String {
    raw.lines()
        .map(|line| match line.find("//") {
            Some(idx) => &line[..idx],
            None => line,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn split_top_level_commas(inner: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut start = 0usize;
    for (i, ch) in inner.char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => depth = depth.saturating_sub(1),
            ',' if depth == 0 => {
                parts.push(&inner[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    parts.push(&inner[start..]);
    parts
}

/// `path as alias` split into its path and alias.
fn split_alias(item: &str) -> (&str, Option<&str>) {
    match item.split_once(" as ") {
        Some((path, alias)) => (path.trim(), Some(alias.trim())),
        None => (item, None),
    }
}

/// The re-export of the last segment of `path` from `spec`, under `alias` when there is one.
fn push_named(out: &mut Vec<ReExport>, spec: String, path: &str, alias: Option<&str>) {
    if let Some(last) = path.rsplit("::").next().filter(|s| !s.is_empty()) {
        let exported = alias.unwrap_or(last);
        out.push(ReExport { spec, passes: Passes::Named(vec![(last.into(), exported.into())].into_boxed_slice()) });
    }
}

fn expand_rust_reexport(spec: &str, out: &mut Vec<ReExport>) {
    let spec = spec.trim();
    if spec.is_empty() {
        return;
    }
    if let Some(open) = spec.find('{')
        && let Some(close) = spec.rfind('}')
        && close > open
    {
        let prefix = spec[..open].trim();
        let inner = spec[open + 1..close].trim();
        for part in split_top_level_commas(inner) {
            let item = part.trim();
            if item.is_empty() {
                continue;
            }
            if item.contains('{') {
                expand_rust_reexport(&format!("{prefix}{item}"), out);
                continue;
            }
            let (raw_item, alias) = split_alias(item);
            if raw_item.is_empty() || alias == Some("_") {
                continue;
            }
            let target = prefix.trim_end_matches(':').trim();
            match raw_item {
                "*" if !target.is_empty() => out.push(ReExport { spec: target.to_owned(), passes: Passes::All }),
                "*" => {}
                "self" => push_named(out, target.to_owned(), target, alias),
                _ => push_named(out, format!("{prefix}{raw_item}"), raw_item, alias),
            }
        }
        return;
    }
    let (raw_path, alias) = split_alias(spec);
    if raw_path.is_empty() || alias == Some("_") {
        return;
    }
    if let Some(prefix) = raw_path.strip_suffix("::*") {
        let target = prefix.trim();
        if !target.is_empty() {
            out.push(ReExport { spec: target.to_owned(), passes: Passes::All });
        }
        return;
    }
    if raw_path.rsplit("::").next() != Some("*") {
        push_named(out, raw_path.to_owned(), raw_path, alias);
    }
}

/// Index-time check matching [`re_exports`]: true only when the source contains a `pub use` (Rust)
/// or `export ... from` (JS/TS) re-export statement, so `exposing_files` skips disk reads on the
/// vast majority of non-barrel importers.
pub(super) fn text_has_reexports(lang: &str, text: &str) -> bool {
    if lang == "rust" {
        return text.contains("pub") && text.contains("use") && RUST_PUB_USE.is_match(text);
    }
    if matches!(lang, "javascript" | "typescript") {
        return text.contains("export") && text.contains("from") && (STAR.is_match(text) || NAMED.is_match(text));
    }
    false
}

fn re_exports(node: &Node) -> Vec<ReExport> {
    if node.lang == "rust" {
        let source = node.read();
        let text = source.text();
        let mut out = Vec::new();
        for found in RUST_PUB_USE.captures_iter(text) {
            let cleaned = strip_rust_line_comments(&found[1]);
            expand_rust_reexport(&cleaned, &mut out);
        }
        return out;
    }
    if !matches!(node.lang, "javascript" | "typescript") {
        return Vec::new();
    }
    let source = node.read();
    let text = source.text();
    let mut out = Vec::new();
    for found in STAR.captures_iter(text) {
        // `export * as ns` binds one namespace object, not the names inside it.
        if found.get(1).is_none() {
            out.push(ReExport { spec: found[2].to_owned(), passes: Passes::All });
        }
    }
    for found in NAMED.captures_iter(text) {
        let pairs: Box<[(Box<str>, Box<str>)]> = found[1]
            .split(',')
            .filter_map(|item| {
                let item = item.trim().trim_start_matches("type ").trim();
                let (imported, exported) = item.split_once(" as ").map_or((item, item), |(a, b)| (a.trim(), b.trim()));
                (!imported.is_empty()).then(|| (imported.into(), exported.into()))
            })
            .collect();
        out.push(ReExport { spec: found[2].to_owned(), passes: Passes::Named(pairs) });
    }
    out
}

/// One specifier of a file, resolved on its own by the graph's import resolver without cloning node metadata.
struct Spec<'a> {
    node: &'a Node,
    raw: [String; 1],
}

impl ImportRecord for Spec<'_> {
    fn rel(&self) -> &str {
        &self.node.rel
    }
    fn lang(&self) -> &str {
        self.node.lang
    }
    fn raw_imports(&self) -> &[String] {
        &self.raw
    }
    fn package_name(&self) -> &str {
        &self.node.package_name
    }
    fn namespace_name(&self) -> &str {
        &self.node.namespace_name
    }
    fn top_level_types(&self) -> &[String] {
        &self.node.top_level_types
    }
    fn set_edges(&mut self, _resolved_imports: Vec<String>, _imported_by: Vec<String>) {}
}

/// The files each specifier of `node`'s re-exports names, in the order given, using the
/// generation's cached [`GraphIndex`] instead of re-reading manifests from disk.
pub(super) fn resolve_specs(graph: &Graph, node: &Node, specs: &[&str]) -> Vec<Vec<String>> {
    if specs.is_empty() {
        return Vec::new();
    }
    let files = graph.file_set();
    let index = graph.graph_index();
    specs
        .iter()
        .map(|spec| {
            let rec = Spec { node, raw: [(*spec).to_owned()] };
            resolve_record_imports(&rec, &files, &index)
        })
        .collect()
}

/// Every file that exposes `name` (declared in `roots`), with the names it exposes it under.
pub(super) fn exposing_files(graph: &Graph, roots: &[String], name: &str) -> Arc<ExposedFiles> {
    let mut key_roots = roots.to_vec();
    key_roots.sort();
    key_roots.dedup();
    key_roots.shrink_to_fit();
    let cache_key = (key_roots, name.to_owned());
    if let Some(cached) = graph.exposing.exposed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&cache_key) {
        return Arc::clone(cached);
    }

    let mut exposed: ExposedFiles = HashMap::with_capacity(roots.len());
    let mut queue: Vec<(String, String)> = Vec::new();
    for root in roots {
        if exposed.entry(root.clone()).or_insert_with(|| HashSet::with_capacity(1)).insert(name.to_owned()) {
            queue.push((root.clone(), name.to_owned()));
        }
    }
    while let Some((rel, exposed_as)) = queue.pop() {
        for &importer_idx in graph.dependent_indices(&rel) {
            let importer = &graph.nodes[importer_idx as usize];
            if !importer.has_reexports {
                continue;
            }
            let importer_rel = importer.rel.as_str();
            let resolved: ResolvedReExports = {
                let cached = graph.exposing.forwarding.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(importer_rel).cloned();
                match cached {
                    Some(hit) => hit,
                    None => {
                        let statements = re_exports(importer);
                        let specs: Vec<&str> = statements.iter().map(|s| s.spec.as_str()).collect();
                        let targets = resolve_specs(graph, importer, &specs);
                        let built: ResolvedReExports = Arc::from(
                            targets
                                .into_iter()
                                .zip(statements.into_iter().map(|s| s.passes))
                                .map(|(ts, passes)| (ts.into_iter().map(String::into_boxed_str).collect::<Box<[Box<str>]>>(), passes))
                                .collect::<Vec<_>>(),
                        );
                        let entry_bytes =
                            (std::mem::size_of::<(Box<str>, ResolvedReExports)>() + 1 + importer_rel.len()) as u64 + resolved_reexports_bytes(&built);
                        let mut map = graph.exposing.forwarding.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        let hit = map
                            .entry(importer_rel.into())
                            .or_insert_with(|| {
                                graph.exposing.bytes.fetch_add(entry_bytes, Ordering::Relaxed);
                                Arc::clone(&built)
                            })
                            .clone();
                        hit
                    }
                }
            };
            for (targets, passes) in resolved.iter() {
                if !targets.iter().any(|t| t.as_ref() == rel) {
                    continue;
                }
                let names: Vec<String> = match passes {
                    Passes::All => vec![exposed_as.clone()],
                    Passes::Named(pairs) => {
                        pairs.iter().filter(|(imported, _)| imported.as_ref() == exposed_as).map(|(_, exported)| exported.to_string()).collect()
                    }
                };
                for forwarded in names {
                    if exposed.entry(importer_rel.to_owned()).or_insert_with(|| HashSet::with_capacity(1)).insert(forwarded.clone()) {
                        queue.push((importer_rel.to_owned(), forwarded));
                    }
                }
            }
        }
    }
    let exposed = Arc::new(exposed);
    let entry_bytes = exposed_entry_bytes(&cache_key, &exposed);
    let mut map = graph.exposing.exposed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let cached = map
        .entry(cache_key)
        .or_insert_with(|| {
            graph.exposing.bytes.fetch_add(entry_bytes, Ordering::Relaxed);
            Arc::clone(&exposed)
        })
        .clone();
    cached
}
