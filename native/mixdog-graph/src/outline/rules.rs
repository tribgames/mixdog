use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, RwLock};

use ast_grep_outline::DEFAULT_OUTLINE_RULES;
use ast_grep_outline::extractor::{SerializableOutlineRule, parse_outline_rules};

use super::extractors::extractors_for;
use crate::scan_lang::{ScanLang, graph_lang_scan_langs};

/// Our parity rules (registered before the ast-grep defaults).
const PARITY_RULES: &str = include_str!("../outline_rules/parity.yml");
/// `rules/outline/*.yml`, concatenated by build.rs (may be empty).
const BUNDLED_RULES: &str = include_str!(concat!(env!("OUT_DIR"), "/outline_rules.yml"));

/// Default rules whose output shape does not fit the FileRecord contract and
/// which a `mixdog-*` rule replaces, or which only cost match time because
/// their symbols are dropped by `symbol_kind` anyway.
const DISABLED_DEFAULT_RULES: &[&str] = &[
    // The `export ...` wrappers report the export statement as the symbol:
    // the span starts at `export` instead of the declaration, and a
    // destructuring `export const { a, b } = x` is named after the whole
    // pattern. The declaration nodes inside are matched by the `mixdog-*`
    // rules (which also carry the isExported predicate the defaults hardcode).
    "ts-export-function",
    "ts-export-class",
    "ts-export-interface",
    "ts-export-type",
    "ts-export-enum",
    "ts-export-const",
    "ts-export-const-typed",
    "ts-export-let",
    "ts-export-let-typed",
    "ts-export-namespace",
    "ts-export-ambient-module",
    "tsx-export-function",
    "tsx-export-class",
    "tsx-export-interface",
    "tsx-export-type",
    "tsx-export-enum",
    "tsx-export-const",
    "tsx-export-const-typed",
    "tsx-export-let",
    "tsx-export-let-typed",
    "tsx-export-namespace",
    "tsx-export-ambient-module",
    "js-export-function",
    "js-export-class",
    "js-export-const",
    "js-export-let",
    // Replaced by the same-id rule in parity.yml (which reports the real
    // export flag); the default member rules keep attaching through the id.
    "ts-class",
    "ts-interface",
    "ts-enum",
    "tsx-class",
    "tsx-interface",
    "tsx-enum",
    "js-class",
    // Named after the whole `type (...)` block; `mixdog-go-type-spec` reports
    // one symbol per spec instead.
    "go-struct-type",
    "go-interface-type",
    "go-type",
    // Go const/var and C globals are not graph symbols; both rules walk every
    // declaration node to decide scope.
    "go-const",
    "go-var",
    "c-global-variable",
    // Module-level assignments are not graph symbols and the scope test runs
    // `stopBy: end` on every assignment in the file.
    "python-module-constant",
    "python-module-variable",
    // `import a.b as c` names the alias clause, and `from a.b.c import x` only
    // matches a single-segment module; `mixdog-python-import-*` report the
    // module path itself.
    "python-import",
    "python-import-from",
];

/// What a rule produces for the graph.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeclaredKind {
    /// `# mixdog-kind: import` — an import edge, never a symbol.
    Import,
    /// Any other `# mixdog-kind:` token — the graph `kind` verbatim.
    Symbol(&'static str),
}

/// A rule file declares the graph kind of each rule in a comment directly
/// above it:
///
///   # mixdog-kind: function
///   id: lua-function
///
/// That keeps the kind vocabulary with the rule instead of in a Rust table a
/// rule author cannot see, and it is the only way to tell apart declarations
/// that share both an ast kind and an LSP symbol type (Zig struct vs union,
/// Elixir def vs defmacro). Rules WITHOUT the marker — ast-grep's defaults and
/// our `parity.yml` — resolve through `symbol_kind` instead.
fn declared_kind_of(doc: &str) -> Option<DeclaredKind> {
    let token = marker_value(doc, "# mixdog-kind:")?;
    if token.is_empty() {
        return None;
    }
    if token == "import" {
        return Some(DeclaredKind::Import);
    }
    Some(DeclaredKind::Symbol(intern_kind(token)))
}

/// The trimmed value of the LAST `marker` comment line in one rule document
/// (`# mixdog-kind:`, `# mixdog-call-kind:`, `# mixdog-call-recv:`), or
/// `None` when the document carries no such line.
pub(crate) fn marker_value<'d>(doc: &'d str, marker: &str) -> Option<&'d str> {
    doc.lines().filter_map(|line| line.trim().strip_prefix(marker)).next_back().map(str::trim)
}

/// Graph kinds are `&'static str` in the FileRecord, and a rule file may name
/// a kind this crate has never seen (a new language's vocabulary). Interning
/// leaks at most one small string per distinct kind, once per process.
pub(super) fn intern_kind(token: &str) -> &'static str {
    static INTERNED: LazyLock<RwLock<HashSet<&'static str>>> = LazyLock::new(|| RwLock::new(HashSet::new()));
    if let Some(found) = INTERNED.read().expect("kind intern").get(token) {
        return found;
    }
    let mut guard = INTERNED.write().expect("kind intern");
    if let Some(found) = guard.get(token) {
        return found;
    }
    let leaked: &'static str = Box::leak(token.to_string().into_boxed_str());
    guard.insert(leaked);
    leaked
}

/// Split a multi-document YAML stream on column-zero `---` separators and
/// parse each document on its own, so one broken rule file cannot take the
/// whole bundle down, every error names its document, and the
/// `# mixdog-kind:` comment can be read per document.
///
/// A document must declare exactly ONE rule: the kind marker is a per-document
/// comment, so two rules in one document would silently share one kind. A
/// document with more is reported and its rules are loaded WITHOUT a declared
/// kind, which also trips the `# mixdog-kind:` coverage test for our own rule
/// files instead of shipping a wrong kind.
pub(super) fn parse_rule_stream(
    source: &str,
    origin: &str,
    rules: &mut Vec<SerializableOutlineRule<ScanLang>>,
    kinds: &mut HashMap<String, DeclaredKind>,
    errors: &mut Vec<String>,
) {
    for (index, doc) in split_yaml_documents(source).into_iter().enumerate() {
        parse_rule_document(doc, origin, index + 1, rules, kinds, errors);
    }
}

fn parse_rule_document(
    doc: &str,
    origin: &str,
    number: usize,
    rules: &mut Vec<SerializableOutlineRule<ScanLang>>,
    kinds: &mut HashMap<String, DeclaredKind>,
    errors: &mut Vec<String>,
) {
    if doc.trim().is_empty() {
        return;
    }
    match parse_outline_rules::<ScanLang>(doc) {
        Ok(parsed) => {
            if parsed.len() > 1 {
                let ids: Vec<&str> = parsed.iter().map(|rule| rule.common().id.as_str()).collect();
                errors.push(format!(
                    "{origin}: document {number}: {} rules in one YAML document ({}); \
                     split them with `---` so `# mixdog-kind:` binds to one rule",
                    parsed.len(),
                    ids.join(", ")
                ));
            } else if let Some(kind) = declared_kind_of(doc) {
                for rule in &parsed {
                    kinds.insert(rule.common().id.clone(), kind);
                }
            }
            rules.extend(parsed);
        }
        Err(error) => errors.push(format!("{origin}: document {number}: {error}")),
    }
}

/// `parity.yml` is written against the TypeScript grammar; `.tsx` files parse
/// with the separate `tsx` grammar and need the very same rules, so every
/// `language: TypeScript` document is loaded a second time with the language
/// line rewritten. Returns `None` for a document that is not TypeScript.
pub(crate) fn tsx_variant(doc: &str) -> Option<String> {
    let mut found = false;
    let mut out = String::with_capacity(doc.len());
    for line in doc.split_inclusive('\n') {
        if !found && line.trim_end() == "language: TypeScript" {
            found = true;
            out.push_str("language: Tsx");
            if line.ends_with('\n') {
                out.push('\n');
            }
            continue;
        }
        out.push_str(line);
    }
    found.then_some(out)
}

/// Parse our own rules, adding the derived TSX copy of every TypeScript
/// document right after it so both grammars keep identical rule order.
fn parse_parity_stream(source: &str, rules: &mut Vec<SerializableOutlineRule<ScanLang>>, kinds: &mut HashMap<String, DeclaredKind>, errors: &mut Vec<String>) {
    for (index, doc) in split_yaml_documents(source).into_iter().enumerate() {
        parse_rule_document(doc, "parity.yml", index + 1, rules, kinds, errors);
        if let Some(tsx) = tsx_variant(doc) {
            parse_rule_document(&tsx, "parity.yml (tsx copy)", index + 1, rules, kinds, errors);
        }
    }
}

pub(crate) fn split_yaml_documents(source: &str) -> Vec<&str> {
    let mut docs = Vec::new();
    let mut start = 0usize;
    let mut offset = 0usize;
    for line in source.split_inclusive('\n') {
        if line.trim_end() == "---" {
            docs.push(&source[start..offset]);
            start = offset + line.len();
        }
        offset += line.len();
    }
    docs.push(&source[start..]);
    docs
}

pub struct LoadedRules {
    pub(super) rules: Vec<SerializableOutlineRule<ScanLang>>,
    pub(super) kinds: HashMap<String, DeclaredKind>,
    pub(super) errors: Vec<String>,
}

fn load_rules() -> LoadedRules {
    let mut rules = Vec::new();
    let mut kinds = HashMap::new();
    let mut errors = Vec::new();
    parse_parity_stream(PARITY_RULES, &mut rules, &mut kinds, &mut errors);
    // Defaults are filtered on their own: a parity rule may REPLACE a default
    // rule by reusing its id (so the default's member rules keep attaching to
    // it), and dropping by id must not take the replacement with it.
    let mut defaults = Vec::new();
    parse_rule_stream(DEFAULT_OUTLINE_RULES, "ast-grep defaults", &mut defaults, &mut kinds, &mut errors);
    // Upstream defaults stay loaded for every language parity.yml touches:
    // dropping them per language was measured and loses symbols in ALL of them
    // (rust 888, csharp 307, python 231, kotlin 12, swift 11, c 8, ruby 8,
    // java 6, php 5, cpp 4, go 3, ts 1) plus the whole `import` statement
    // vocabulary of ts/js. parity.yml is the OVERRIDE layer, not a fork; only
    // the individual default rules listed above are switched off.
    defaults.retain(|rule| !DISABLED_DEFAULT_RULES.contains(&rule.common().id.as_str()));
    rules.extend(defaults);

    parse_rule_stream(BUNDLED_RULES, "rules/outline", &mut rules, &mut kinds, &mut errors);

    LoadedRules { rules, kinds, errors }
}

pub(super) static RULES: LazyLock<LoadedRules> = LazyLock::new(load_rules);

/// Outline and call rule-load diagnostics together: broken rule documents,
/// documents holding more than one rule, and call rules without a kind marker
/// or `$NAME`. Empty on a healthy build; surfaced by `--langs` and
/// `--outline` so rule authors see their own mistakes instead of a silently
/// smaller graph.
pub fn rule_errors() -> &'static [String] {
    static ALL: LazyLock<Vec<String>> = LazyLock::new(|| {
        let mut errors = RULES.errors.clone();
        errors.extend(crate::calls::load_errors().iter().cloned());
        errors
    });
    &ALL
}

/// Compile diagnostics for one graph language: outline AND call rules that
/// parsed but cannot run (unknown node kind for this grammar, bad pattern, or
/// no `kind:` to index the walk on). Compiling is cached, so this is cheap
/// after the first call for the language.
pub fn language_rule_errors(graph_lang: &str) -> Vec<String> {
    let mut errors: Vec<String> = graph_lang_scan_langs(graph_lang).iter().flat_map(|lang| extractors_for(*lang).errors.clone()).collect();
    errors.extend(crate::calls::language_rule_errors(graph_lang));
    errors
}

/// True when the graph language id has at least one COMPILED item rule, i.e.
/// it can actually produce symbols. This is the gate the extraction registry
/// uses, so a language stops being a graph source language the moment its
/// rules are gone or stop compiling — and starts being one the moment
/// `rules/outline/*.yml` covers it.
pub fn has_rules(graph_lang: &str) -> bool {
    graph_lang_scan_langs(graph_lang).iter().any(|lang| !extractors_for(*lang).is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rule_bundle_has_no_load_errors() {
        assert!(rule_errors().is_empty(), "{:?}", rule_errors());
    }
}
