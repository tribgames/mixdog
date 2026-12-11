//! Which files expose a declared name, and under which names: the declaring files plus every module that
//! re-exports it through JS/TS `export * from` / `export { name as alias } from` or Rust `pub use`
//! bindings, followed to a fixed point (a cycle of barrels ends when no new (file, name) pair appears).

use std::collections::{HashMap, HashSet};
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
    Named(Vec<(String, String)>),
}

struct ReExport {
    spec: String,
    passes: Passes,
}

type ResolvedReExports = Arc<Vec<(Vec<String>, Passes)>>;
type ExposedKey = (Vec<String>, String);
type ExposedFiles = HashMap<String, HashSet<String>>;

/// Per-generation cache of parsed/resolved barrel re-exports and fixed-point `exposing_files`
/// results. Lives on [`Graph`], so a new generation starts clean.
#[derive(Default)]
pub(super) struct ExposingCache {
    forwarding: Mutex<HashMap<String, ResolvedReExports>>,
    exposed: Mutex<HashMap<ExposedKey, ExposedFiles>>,
}

impl ExposingCache {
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
            let (raw_item, alias) = match item.split_once(" as ") {
                Some((a, b)) => (a.trim(), Some(b.trim())),
                None => (item, None),
            };
            if raw_item.is_empty() || alias == Some("_") {
                continue;
            }
            if raw_item == "*" {
                let target = prefix.trim_end_matches(':').trim();
                if !target.is_empty() {
                    out.push(ReExport { spec: target.to_owned(), passes: Passes::All });
                }
            } else if raw_item == "self" {
                let target = prefix.trim_end_matches(':').trim();
                if let Some(last) = target.rsplit("::").next().filter(|s| !s.is_empty()) {
                    let exported = alias.unwrap_or(last);
                    out.push(ReExport { spec: target.to_owned(), passes: Passes::Named(vec![(last.to_owned(), exported.to_owned())]) });
                }
            } else {
                let full = format!("{prefix}{raw_item}");
                if let Some(last) = raw_item.rsplit("::").next().filter(|s| !s.is_empty()) {
                    let exported = alias.unwrap_or(last);
                    out.push(ReExport { spec: full, passes: Passes::Named(vec![(last.to_owned(), exported.to_owned())]) });
                }
            }
        }
        return;
    }
    let (raw_path, alias) = match spec.split_once(" as ") {
        Some((a, b)) => (a.trim(), Some(b.trim())),
        None => (spec, None),
    };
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
    if let Some(last) = raw_path.rsplit("::").next().filter(|s| !s.is_empty() && *s != "*") {
        let exported = alias.unwrap_or(last);
        out.push(ReExport { spec: raw_path.to_owned(), passes: Passes::Named(vec![(last.to_owned(), exported.to_owned())]) });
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
        let pairs = found[1]
            .split(',')
            .filter_map(|item| {
                let item = item.trim().trim_start_matches("type ").trim();
                let (imported, exported) = item.split_once(" as ").map_or((item, item), |(a, b)| (a.trim(), b.trim()));
                (!imported.is_empty()).then(|| (imported.to_owned(), exported.to_owned()))
            })
            .collect();
        out.push(ReExport { spec: found[2].to_owned(), passes: Passes::Named(pairs) });
    }
    out
}

/// One specifier of a file, resolved on its own by the graph's import resolver.
struct Spec {
    rel: String,
    lang: String,
    raw: Vec<String>,
    package: String,
    namespace: String,
    types: Vec<String>,
    resolved: Vec<String>,
}

impl ImportRecord for Spec {
    fn rel(&self) -> &str {
        &self.rel
    }
    fn lang(&self) -> &str {
        &self.lang
    }
    fn raw_imports(&self) -> &[String] {
        &self.raw
    }
    fn package_name(&self) -> &str {
        &self.package
    }
    fn namespace_name(&self) -> &str {
        &self.namespace
    }
    fn top_level_types(&self) -> &[String] {
        &self.types
    }
    fn set_edges(&mut self, resolved_imports: Vec<String>, _imported_by: Vec<String>) {
        self.resolved = resolved_imports;
    }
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
            let rec = Spec {
                rel: node.rel.clone(),
                lang: node.lang.to_owned(),
                raw: vec![(*spec).to_owned()],
                package: node.package_name().to_owned(),
                namespace: node.namespace_name().to_owned(),
                types: node.top_level_types().to_vec(),
                resolved: Vec::new(),
            };
            resolve_record_imports(&rec, files, index)
        })
        .collect()
}

/// Every file that exposes `name` (declared in `roots`), with the names it exposes it under.
pub(super) fn exposing_files(graph: &Graph, roots: &[String], name: &str) -> HashMap<String, HashSet<String>> {
    let mut key_roots = roots.to_vec();
    key_roots.sort();
    key_roots.dedup();
    let cache_key = (key_roots, name.to_owned());
    if let Some(cached) = graph.exposing.exposed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(&cache_key) {
        return cached.clone();
    }

    let mut exposed: HashMap<String, HashSet<String>> = HashMap::new();
    let mut queue: Vec<(String, String)> = Vec::new();
    for root in roots {
        if exposed.entry(root.clone()).or_default().insert(name.to_owned()) {
            queue.push((root.clone(), name.to_owned()));
        }
    }
    while let Some((rel, exposed_as)) = queue.pop() {
        for &importer_idx in graph.dependent_indices(&rel) {
            let importer = &graph.nodes[importer_idx as usize];
            if !importer.has_reexports {
                continue;
            }
            let importer_rel = &importer.rel;
            let resolved: ResolvedReExports = {
                let cached = graph.exposing.forwarding.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(importer_rel).cloned();
                match cached {
                    Some(hit) => hit,
                    None => {
                        let statements = re_exports(importer);
                        let specs: Vec<&str> = statements.iter().map(|s| s.spec.as_str()).collect();
                        let targets = resolve_specs(graph, importer, &specs);
                        let built: ResolvedReExports = Arc::new(targets.into_iter().zip(statements.into_iter().map(|s| s.passes)).collect());
                        graph.exposing.forwarding.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(importer_rel.clone(), built.clone());
                        built
                    }
                }
            };
            for (targets, passes) in resolved.iter() {
                if !targets.contains(&rel) {
                    continue;
                }
                let names: Vec<String> = match passes {
                    Passes::All => vec![exposed_as.clone()],
                    Passes::Named(pairs) => pairs.iter().filter(|(imported, _)| *imported == exposed_as).map(|(_, exported)| exported.clone()).collect(),
                };
                for forwarded in names {
                    if exposed.entry(importer_rel.clone()).or_default().insert(forwarded.clone()) {
                        queue.push((importer_rel.clone(), forwarded));
                    }
                }
            }
        }
    }
    graph.exposing.exposed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(cache_key, exposed.clone());
    exposed
}
