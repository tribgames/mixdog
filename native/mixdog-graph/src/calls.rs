// Rule-driven call-site extraction.
//
// `calls` is the AST answer to "who calls what": every call site a file
// contains, with the callee name node's own position, so `code_graph`
// callers/callees stop guessing from text. It is produced by the SAME
// traversal that produces symbols and imports (`outline::LangExtractors`), so
// a file is parsed and walked exactly once.
//
// The wire shape is a positional tuple (see `CallInfo`) and `--langs` reports
// `callsFormat: 2`; `--outline` keeps the readable object form (`CallDebug`)
// because that mode exists for rule authors, not for the graph.
//
// RULES
// -----
// One YAML document per rule in `rules/calls/<lang>.yml`, bundled into the
// binary by build.rs exactly like `rules/outline/*.yml`, and parsed with the
// ast-grep OUTLINE rule schema (`role: item`) so rule authors write one rule
// dialect, not two. Every `language: TypeScript` document is also loaded as a
// `language: Tsx` copy, because `.ts` and `.tsx` are separate grammars.
//
// Three things a call rule must carry, on top of the outline schema:
//
//   * `# mixdog-call-kind: call | method | new` — a per-document comment
//     marker (the same shape as outline's `# mixdog-kind:`). `method` means a
//     receiver or qualifier is present, `new` is EXPLICIT constructor syntax
//     only (`new Foo()`, not `Foo()` in a language without `new`).
//   * `$NAME` — bound to the callee NAME NODE. The node decides `line`,
//     `col` and `endCol`; the rule's `name:` template decides the emitted
//     text (normally `$NAME`, i.e. the node's own text: the LAST segment of
//     the callee, `foo` for `a.b.foo()`).
//   * `$RECV` — optional, bound to the receiver/qualifier node. Present =>
//     `recv` is that node's source text; absent => `recv` is omitted.
//   * `# mixdog-call-recv: <text>` — optional literal receiver, used by the
//     grammars that keep a KEYWORD receiver as an anonymous token with no
//     node to bind (`this.ping()` in Dart and C#). It applies only when
//     `$RECV` is unbound, so a rule can never overwrite a real receiver.
//
// A rule that does not compile, holds more than one rule per document, misses
// the kind marker or never binds `$NAME` is reported through
// `outline::rule_errors()` / `language_rule_errors()` — the same
// `--langs ruleErrors` channel outline rules use — instead of silently
// emitting nothing.
//
// WHAT IS NOT A CALL
// ------------------
// Comments and string contents never match, because rules match AST nodes and
// neither carries call syntax. Declarations are not calls even in the
// languages whose grammar files them under a call node (Elixir `def`,
// `defmodule`); see rules/calls/elixir.yml. Call-syntax decorators and
// annotations (`@deco()`) DO contain a call node and are therefore call
// sites; bare ones (`@deco`) are not.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, RwLock};

use ast_grep_config::GlobalRules;
use ast_grep_core::Node;
use ast_grep_core::replacer::{Content, Replacer};
use ast_grep_core::tree_sitter::StrDoc;
use ast_grep_outline::extractor::{ItemExtractor, SerializableOutlineRule, parse_outline_rules};
use ast_grep_outline::options::OutlineEntryDetail;
use serde::Serialize;

use crate::outline::{collapse_whitespace, index_by_kind, marker_value, split_yaml_documents, tsx_variant};
use crate::scan_lang::{ScanLang, cached_for_lang, graph_lang_scan_langs};
use crate::spans::{ContainmentSweep, SymbolSpan};

/// `rules/calls/*.yml`, concatenated by build.rs (may be empty).
const BUNDLED_CALL_RULES: &str = include_str!(concat!(env!("OUT_DIR"), "/call_rules.yml"));

/// The three call kinds a rule may declare.
const KINDS: [&str; 3] = ["call", "method", "new"];

/// Wire format version of the `calls` array, reported by `--langs` as
/// `callsFormat` so the consumer can tell the shapes apart.
pub const CALLS_FORMAT: u8 = 2;

/// Longest `recv` kept on the wire, in characters. A receiver is used for a
/// self-receiver test (`this`/`self`/…) and for display, so a multi-line
/// expression costs bytes without adding information.
const RECV_MAX_CHARS: usize = 64;

/// One call site in a FileRecord.
///
/// WIRE FORMAT v2 — a POSITIONAL TUPLE, not an object:
///
///   [name, line, col, kind, recv, inSymbol]
///
/// because the object form spent more bytes on repeated key names than on
/// data (one repo: 30.2 MB of a 41.8 MB walk, `inSymbol` alone 23.8%).
/// `kind` is `0` call / `1` method / `2` new, `recv` and `inSymbol` are `""`
/// when absent, and `endCol` is gone: it is always `col` + the character
/// length of `name`. `line` is 1-based, `col` is a 0-based CHARACTER column
/// of the callee name node (the column rule `SymbolInfo` uses).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallInfo {
    /// Callee identifier, last segment only.
    pub name: String,
    pub line: u32,
    pub col: u32,
    /// Exclusive end column of the name node. Not serialized in v2 (it is
    /// `col + name.chars().count()`); kept for the `--outline` debug dump.
    pub end_col: u32,
    /// `call` | `method` | `new`.
    pub kind: &'static str,
    /// Receiver/qualifier source text, normalized; `""` when the call has none.
    pub recv: String,
    /// Innermost enclosing outline symbol, `""` at top level.
    pub in_symbol: String,
}

/// `call` → 0, `method` → 1, `new` → 2.
pub fn kind_code(kind: &str) -> u8 {
    match kind {
        "method" => 1,
        "new" => 2,
        _ => 0,
    }
}

impl Serialize for CallInfo {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeTuple;
        let mut tuple = serializer.serialize_tuple(6)?;
        tuple.serialize_element(&self.name)?;
        tuple.serialize_element(&self.line)?;
        tuple.serialize_element(&self.col)?;
        tuple.serialize_element(&kind_code(self.kind))?;
        tuple.serialize_element(&self.recv)?;
        tuple.serialize_element(&self.in_symbol)?;
        tuple.end()
    }
}

/// The readable object form, for `--outline` only: rule authors validate
/// rules against real sources there, and a tuple is unreadable. It carries
/// the derived `endCol` and the `kind` token instead of its code.
#[derive(Serialize, Debug, Clone)]
pub struct CallDebug<'a> {
    pub name: &'a str,
    pub line: u32,
    pub col: u32,
    #[serde(rename = "endCol")]
    pub end_col: u32,
    pub kind: &'static str,
    #[serde(skip_serializing_if = "str::is_empty")]
    pub recv: &'a str,
    #[serde(rename = "inSymbol")]
    pub in_symbol: &'a str,
}

impl<'a> From<&'a CallInfo> for CallDebug<'a> {
    fn from(call: &'a CallInfo) -> Self {
        Self { name: &call.name, line: call.line, col: call.col, end_col: call.end_col, kind: call.kind, recv: &call.recv, in_symbol: &call.in_symbol }
    }
}

/// Receiver text as it goes on the wire: whitespace runs (including the
/// newlines of a multi-line receiver expression) collapse to one space, and
/// anything longer than `RECV_MAX_CHARS` is cut to 63 characters plus `…`.
fn normalize_recv(text: &str) -> String {
    let collapsed = collapse_whitespace(text);
    if collapsed.chars().count() <= RECV_MAX_CHARS {
        return collapsed;
    }
    let mut out: String = collapsed.chars().take(RECV_MAX_CHARS - 1).collect();
    out.push('…');
    out
}

/// A matched call before `inSymbol` resolution.
pub struct RawCall {
    pub name: String,
    /// Already normalized; `""` when the call has no receiver.
    pub recv: String,
    pub kind: &'static str,
    pub line: u32,
    pub col: u32,
    pub end_col: u32,
    /// Byte offset of the name node start: the position `inSymbol`
    /// containment keys on (`finish` dedups on `line`/`col` instead).
    pub name_start: usize,
}

// ---------------------------------------------------------------- rule load

/// One loaded call rule: the rule itself, its declared kind, and the literal
/// receiver its `# mixdog-call-recv:` marker supplies (if any).
struct CallRule {
    rule: SerializableOutlineRule<ScanLang>,
    kind: &'static str,
    recv: Option<&'static str>,
    direct_name: bool,
}

fn is_direct_name_rule(doc: &str) -> bool {
    let mut found = false;
    for line in doc.lines() {
        if let Some(rest) = line.strip_prefix("name:") {
            let val = rest.trim().trim_matches('"').trim_matches('\'');
            if val != "$NAME" {
                return false;
            }
            found = true;
        }
    }
    found
}

struct LoadedCallRules {
    rules: Vec<CallRule>,
    errors: Vec<String>,
}

/// `# mixdog-call-kind: call|method|new`, the per-document kind marker.
fn call_kind_of(doc: &str) -> Result<&'static str, String> {
    let Some(token) = marker_value(doc, "# mixdog-call-kind:") else {
        return Err("no `# mixdog-call-kind: call|method|new` marker".to_string());
    };
    KINDS.iter().find(|kind| **kind == token).copied().ok_or_else(|| format!("unknown call kind `{token}`; use call, method or new"))
}

/// `# mixdog-call-recv: <text>`, the optional literal-receiver marker. The
/// text is leaked once per rule document at load time, which happens once per
/// process.
fn call_recv_of(doc: &str) -> Option<&'static str> {
    let token = marker_value(doc, "# mixdog-call-recv:")?;
    if token.is_empty() {
        return None;
    }
    Some(Box::leak(token.to_string().into_boxed_str()))
}

fn parse_call_document(doc: &str, origin: &str, number: usize, rules: &mut Vec<CallRule>, errors: &mut Vec<String>) {
    if doc.trim().is_empty() {
        return;
    }
    let kind = match call_kind_of(doc) {
        Ok(kind) => kind,
        Err(error) => {
            errors.push(format!("{origin}: document {number}: {error}"));
            return;
        }
    };
    // The name node is what `line`/`col`/`endCol` report, so a rule that never
    // binds it can only produce positionless calls: refuse it at load time
    // rather than dropping its matches one by one at walk time.
    if !doc.contains("$NAME") {
        errors.push(format!("{origin}: document {number}: call rule does not bind `$NAME` to the callee name node"));
        return;
    }
    match parse_outline_rules::<ScanLang>(doc) {
        Ok(parsed) => {
            if parsed.len() != 1 {
                let ids: Vec<&str> = parsed.iter().map(|rule| rule.common().id.as_str()).collect();
                errors.push(format!(
                    "{origin}: document {number}: {} rules in one YAML document ({}); \
                     split them with `---` so `# mixdog-call-kind:` binds to one rule",
                    parsed.len(),
                    ids.join(", ")
                ));
                return;
            }
            let recv = call_recv_of(doc);
            let direct_name = is_direct_name_rule(doc);
            for rule in parsed {
                match rule {
                    SerializableOutlineRule::Item(_) => rules.push(CallRule { rule, kind, recv, direct_name }),
                    SerializableOutlineRule::Member(_) => errors.push(format!(
                        "{origin}: document {number}: call rule `{}` uses `role: member`; \
                         call rules are always `role: item`",
                        rule.common().id
                    )),
                }
            }
        }
        Err(error) => errors.push(format!("{origin}: document {number}: {error}")),
    }
}

fn load_rules() -> LoadedCallRules {
    let mut rules = Vec::new();
    let mut errors = Vec::new();
    for (index, doc) in split_yaml_documents(BUNDLED_CALL_RULES).into_iter().enumerate() {
        parse_call_document(doc, "rules/calls", index + 1, &mut rules, &mut errors);
        // `.tsx` parses with its own grammar and needs the identical rule.
        if let Some(tsx) = tsx_variant(doc) {
            parse_call_document(&tsx, "rules/calls (tsx copy)", index + 1, &mut rules, &mut errors);
        }
    }
    LoadedCallRules { rules, errors }
}

static RULES: LazyLock<LoadedCallRules> = LazyLock::new(load_rules);

/// Call-rule load diagnostics that belong to no single language. Merged into
/// `outline::rule_errors()`, which is what `--langs` and `--outline` print.
pub fn load_errors() -> &'static [String] {
    &RULES.errors
}

/// Compile diagnostics for one graph language's call rules.
pub fn language_rule_errors(graph_lang: &str) -> Vec<String> {
    graph_lang_scan_langs(graph_lang).iter().flat_map(|lang| extractors_for(*lang).errors.clone()).collect()
}

// ------------------------------------------------------------- compilation

/// Compiled call rules for one grammar, indexed by node kind.
pub struct CallExtractors {
    items: Vec<ItemExtractor<ScanLang>>,
    /// `# mixdog-call-kind:` per item extractor.
    kinds: Vec<&'static str>,
    /// `# mixdog-call-recv:` per item extractor (literal fallback receiver).
    recvs: Vec<Option<&'static str>>,
    /// True when the rule's `name:` template is literally `$NAME`.
    direct_name: Vec<bool>,
    /// node kind id → extractor indices, in rule order.
    by_kind: Vec<Vec<usize>>,
    /// Rules of this grammar that parsed but cannot run.
    errors: Vec<String>,
}

impl CallExtractors {
    /// `rules` is the loaded bundle (`RULES.rules`) in production; the
    /// parameter exists so a test can compile a deliberately broken rule set
    /// without touching the process-wide bundle.
    fn compile(lang: ScanLang, rules: &[CallRule]) -> Self {
        let globals = GlobalRules::default();
        let mut items = Vec::new();
        let mut kinds = Vec::new();
        let mut recvs = Vec::new();
        let mut direct_name = Vec::new();
        let mut errors = Vec::new();
        for entry in rules {
            if entry.rule.common().language != lang {
                continue;
            }
            let id = entry.rule.common().id.clone();
            let SerializableOutlineRule::Item(item) = entry.rule.clone() else {
                continue;
            };
            match ItemExtractor::try_from(item, &globals, OutlineEntryDetail::Name) {
                Ok(extractor) => {
                    items.push(extractor);
                    kinds.push(entry.kind);
                    recvs.push(entry.recv);
                    direct_name.push(entry.direct_name);
                }
                Err(error) => errors.push(format!("{lang}: call rule `{id}` does not compile: {error}")),
            }
        }

        let by_kind = index_by_kind(lang, "call", &items, &mut errors);

        Self { items, kinds, recvs, direct_name, by_kind, errors }
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(crate) fn has_anon_kinds(&self, ts_lang: &tree_sitter::Language) -> bool {
        self.by_kind.iter().enumerate().any(|(kind, indices)| !indices.is_empty() && !ts_lang.node_kind_is_named(kind as u16))
    }

    /// First call rule that matches this node, in rule order.
    pub fn match_at<'t>(&self, node: &Node<'t, StrDoc<ScanLang>>, text: &str) -> Option<RawCall> {
        let indices = self.by_kind.get(node.kind_id() as usize)?;
        for &index in indices {
            let extractor = &self.items[index];
            let Some(node_match) = extractor.match_node(node) else {
                continue;
            };
            // `$NAME` is checked at load time, so an unbound one here means
            // the rule's own alternative branch did not bind it.
            let Some(name_node) = node_match.get_env().get_match("NAME") else {
                continue;
            };
            let name = if self.direct_name[index] {
                text.get(name_node.range()).map(str::trim).unwrap_or_default().to_string()
            } else {
                let bytes = extractor.common.name.generate_replacement(&node_match);
                <String as Content>::encode_bytes(&bytes).trim().to_string()
            };
            if name.is_empty() {
                continue;
            }
            let start = name_node.start_pos();
            let end = name_node.end_pos();
            return Some(RawCall {
                name,
                recv: node_match
                    .get_env()
                    .get_match("RECV")
                    .and_then(|node| text.get(node.range()))
                    .map(normalize_recv)
                    .or_else(|| self.recvs[index].map(str::to_string))
                    .unwrap_or_default(),
                kind: self.kinds[index],
                line: start.line() as u32 + 1,
                col: start.column(name_node) as u32,
                end_col: end.column(name_node) as u32,
                name_start: name_node.range().start,
            });
        }
        None
    }
}

static COMPILED: LazyLock<RwLock<HashMap<ScanLang, Arc<CallExtractors>>>> = LazyLock::new(|| RwLock::new(HashMap::new()));

/// Compiled call extractors for `lang`, compiled on first use and shared after.
pub fn extractors_for(lang: ScanLang) -> Arc<CallExtractors> {
    cached_for_lang(&COMPILED, lang, "call cache", || CallExtractors::compile(lang, &RULES.rules))
}

/// Resolve `inSymbol` and emit the contract order.
///
/// `symbols` are the file's declaration spans, already sorted for
/// `ContainmentSweep` (start ASC, end DESC) by the caller that also uses them
/// to resolve symbol parents.
pub fn finish(mut raw: Vec<RawCall>, symbols: &[SymbolSpan<'_>]) -> Vec<CallInfo> {
    raw.sort_by(|a, b| (a.line, a.col, &a.name, a.kind).cmp(&(b.line, b.col, &b.name, b.kind)));
    // One name node is one call site: a second rule matching the same callee
    // (a nested node that re-reports it) never doubles the list.
    raw.dedup_by(|a, b| a.line == b.line && a.col == b.col && a.name == b.name);

    let mut sweep = ContainmentSweep::new(symbols);
    let mut calls = Vec::with_capacity(raw.len());
    for call in raw {
        let in_symbol = sweep.innermost_at(call.name_start).map(str::to_string).unwrap_or_default();
        calls.push(CallInfo { name: call.name, line: call.line, col: call.col, end_col: call.end_col, kind: call.kind, recv: call.recv, in_symbol });
    }
    calls
}
