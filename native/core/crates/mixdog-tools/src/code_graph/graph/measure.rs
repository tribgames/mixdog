//! Node-model byte estimates of a graph, its records and its runtime caches, as the memory budget counts them.

use super::*;

/// Node's runtime caches of a resident graph (graph-model.mjs:150 `GRAPH_RUNTIME_CACHE_KEYS`) as the casing hint and
/// the memory budget see them.
#[derive(Default)]
pub(in crate::code_graph) struct Runtime {
    /// `_symbolTokenIndex` keys (`<language|*>|<name>`) in first-lookup order, every name a query has looked up in
    /// this graph, found or not, with the bytes of its entry (the key and its candidate rels).
    pub keys: Vec<(String, u64)>,
    /// Rels whose source a query read, with the bytes of their `_sourceTextCache`, `_sourceLinesCache` and
    /// `_maskedLinesCache` entries.
    pub sources: HashMap<String, u64>,
    /// The graph's token index (symbol-index.mjs `_tokenIndexes`) is built: every query awaits it, and the runtime
    /// cache clear leaves it.
    pub queried: bool,
}

const RUNTIME_CACHE_KEYS: [&str; 6] =
    ["_referenceSearchCache", "_keywordSearchCache", "_maskedLinesCache", "_sourceLinesCache", "_sourceTextCache", "_symbolTokenIndex"];

impl Runtime {
    /// graph-model.mjs:204 `_estimateGraphRetainedBytes` over the runtime caches: each key and its Map
    /// (`_estimateRuntimeCacheBytes`, graph-model.mjs:240).
    pub fn cache_bytes(&self) -> u64 {
        let maps: u64 = RUNTIME_CACHE_KEYS.iter().map(|k| 8 + js_str(k) + 48).sum();
        maps + self.keys.iter().map(|(_, b)| b).sum::<u64>() + self.sources.values().sum::<u64>()
    }

    /// graph-model.mjs:285 `_clearGraphRuntimeCaches`.
    pub fn clear(&mut self) {
        self.keys.clear();
        self.sources.clear();
    }
}

pub(in crate::code_graph) type Lookups = std::sync::Arc<std::sync::Mutex<Runtime>>;

/// `_estimateValueBytes` (graph-model.mjs:249) of a string: 16 + 2 per UTF-16 unit.
pub(in crate::code_graph) fn js_str(s: &str) -> u64 {
    js_units(if s.is_ascii() { s.len() } else { s.encode_utf16().count() })
}

fn js_units(n: usize) -> u64 {
    16 + 2 * n as u64
}

/// `_estimateValueBytes` of an array of strings.
pub(super) fn js_strings<'a>(items: impl IntoIterator<Item = &'a str>) -> u64 {
    items.into_iter().map(|s| 8 + js_str(s)).sum::<u64>() + 24
}

/// One own property of an object: its slot, its key and its value.
fn field(key: &str, value: u64) -> u64 {
    8 + js_str(key) + value
}

/// `js_value` of a symbol as it serializes (an object of its set members), counted off the symbol itself: a value tree
/// built per symbol only to be measured was most of what indexing a tree allocated.
fn symbol_bytes(symbol: &Sym<'_>) -> u64 {
    let mut bytes = 48
        + field("name", js_str(symbol.name))
        + field("kind", js_str(symbol.kind))
        + field("startLine", 8)
        + field("endLine", 8)
        + field("startCol", 8)
        + field("endCol", 8);
    if symbol.exported {
        bytes += field("exported", 4);
    }
    if !symbol.sig.is_empty() {
        bytes += field("sig", js_str(symbol.sig));
    }
    if !symbol.parent.is_empty() {
        bytes += field("parent", js_str(symbol.parent));
    }
    if !symbol.owner.is_empty() {
        bytes += field("owner", js_str(symbol.owner));
    }
    bytes
}

/// `js_value` of a call as it serializes (the tuple of name, line, column, kind code, receiver and enclosing symbol).
pub(super) fn call_bytes(call: &CallInfo) -> u64 {
    24 + 6 * 8 + js_str(&call.name) + 3 * 8 + js_str(&call.recv) + js_str(&call.in_symbol)
}

/// The source-cache entries Node keeps for a file it read (`{ fingerprint, text }` and `{ fingerprint, lines }` twice),
/// each with its Map slot and key. The lines are counted off the text (`text.split(/\r?\n/)`: one line per `\n` plus
/// the last, each `\r\n` or `\n` dropped), not split again.
pub(super) fn source_entry_bytes(rel: &str, text: &str) -> u64 {
    let slot = 24 + js_str(rel);
    let fingerprint = field("fingerprint", js_units(16));
    let text_units = text.encode_utf16().count() as u64;
    let breaks = text.matches('\n').count() as u64;
    let carriage = text.matches("\r\n").count() as u64;
    let lines_units = text_units - breaks - carriage;
    let lines_bytes = 24 + (breaks + 1) * (8 + 16) + 2 * lines_units;
    let text = slot + 48 + fingerprint + field("text", js_str(text));
    let lines = slot + 48 + fingerprint + field("lines", lines_bytes);
    text + 2 * lines
}

/// Node's graph signature (`<sha1 hex>#calls2`) and record schema version.
const SIGNATURE_UNITS: usize = 47;
const SCHEMA_VERSION: &str = "sym-record-v2-unified-kinds";

impl Graph {
    /// Computes `(base_bytes, token_index_bytes)` in one pass without cloning the word table or
    /// allocating a temporary reverse-import map: reuses CSR `self.reverse` and `self.token_index`
    /// and borrows `Words` under one short shared read lock.
    ///
    /// Matches graph-model.mjs:167 `_estimateGraphBaseBytes` and symbol-index.mjs:73
    /// `_buildTokenIndex` (nodes shaped as build-file-infos.mjs:150 `assembleGraphNodes`, or for
    /// `from_disk`, graph-model.mjs:72 `_deserializeGraph`).
    pub(super) fn resident_bytes(&self, root_key: &str, from_disk: bool) -> (u64, u64) {
        let utf16_len = |s: &str| if s.is_ascii() { s.len() } else { s.encode_utf16().count() };
        let root_units = utf16_len(root_key);
        let abs = |rel: &str| js_units(root_units + 1 + utf16_len(rel));
        let mut nodes = 48 + 24 * self.nodes.len() as u64;
        let mut reverse_bytes = 48u64;
        for (idx, node) in self.nodes.iter().enumerate() {
            let symbols = 24 + node.symbols.iter().map(|s| 8 + symbol_bytes(&s)).sum::<u64>();
            let calls = match (node.calls_bytes, from_disk) {
                (Some(bytes), false) => bytes,
                _ => 0,
            };
            // Each non-skipped node contributes its JS array header (24 B); the per-token
            // `8 + js_str(tok)` sum across all nodes is added once below from `self.token_index`.
            let tokens_header = if from_disk && node.tokens.is_empty() { 0 } else { 24 };
            let resolved = self.import_rels_of(idx).map(|r| 8 + abs(r)).sum::<u64>() + 24;
            let importers = self.reverse.slice(idx);
            let imported_by = js_strings(importers.iter().map(|&from| self.nodes[from as usize].rel.as_str()));
            if !importers.is_empty() {
                reverse_bytes += 24 + js_str(&node.rel) + 48 + importers.iter().map(|&from| 16 + js_str(&self.nodes[from as usize].rel)).sum::<u64>();
            }
            let object = 48
                + field("abs", abs(&node.rel))
                + field("rel", js_str(&node.rel))
                + field("lang", js_str(node.lang))
                + field("fingerprint", js_units(16))
                + field("parseError", js_str(&node.parse_error))
                + field("rawImports", js_strings(node.raw_imports.iter().map(String::as_str)))
                + field("resolvedImportsRel", js_strings(self.import_rels_of(idx)))
                + field("resolvedImports", resolved)
                + field("importedBy", imported_by)
                + field("packageName", js_str(&node.package_name))
                + field("namespaceName", js_str(&node.namespace_name))
                + field("goPackageName", js_str(&node.go_package_name))
                + field("topLevelTypes", js_strings(node.top_level_types.iter().map(String::as_str)))
                + field("tokenSymbols", tokens_header)
                + field("symbols", symbols)
                + field("calls", calls);
            nodes += js_str(&node.rel) + object;
        }
        let mut token_index_bytes = 48 + 2 * 24 + 16 * self.nodes.len() as u64;
        let mut all_node_tokens_bytes = 0u64;
        self.with_words(|words| {
            for id in 0..self.token_index.slot_count() {
                let count = self.token_index.count(id) as u64;
                if count == 0 {
                    continue;
                }
                let tok_bytes = js_str(words.word(id as u32));
                all_node_tokens_bytes += count * (8 + tok_bytes);
                token_index_bytes += 24 + tok_bytes + 8;
                if count >= 2 {
                    token_index_bytes += (24 + 2 * 16 - 8) + (count - 2) * 16;
                }
            }
        });
        nodes += all_node_tokens_bytes;
        let mut base = 48
            + field("cwd", js_units(root_units))
            + field("nodes", nodes)
            + field("reverse", reverse_bytes)
            + field("schemaVersion", js_str(SCHEMA_VERSION))
            + field("builtAt", 8)
            + field("signature", js_units(SIGNATURE_UNITS))
            + field("_symbolTokenIndexDirty", 4);
        if from_disk {
            base += field("_callsHydration", js_str("pending"));
        } else {
            base += field("truncated", 4);
        }
        (base, token_index_bytes)
    }
}
