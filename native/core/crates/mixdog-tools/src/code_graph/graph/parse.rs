//! Parsing source files into records, interned into the word table in batches.

use super::generation::Slot;
use super::measure::call_bytes;
use super::source::read_observed;
use super::*;

pub(super) fn relative_to<'a>(root: &Path, path: &'a Path) -> Result<&'a Path, String> {
    path.strip_prefix(root).map_err(|e| format!("path is outside graph root ({}): {e}", path.display()))
}

/// Parsed file ready for bulk word-table interning without holding `Words` during tree-sitter parsing.
pub(super) struct ParsedFile {
    rel: String,
    lang: &'static str,
    scan_lang: Option<ScanLang>,
    parse_error: String,
    symbols: Symbols,
    raw_imports: Vec<String>,
    package_name: String,
    namespace_name: String,
    go_package_name: String,
    top_level_types: Vec<String>,
    tokens: Vec<String>,
    token_ident_counts: Vec<u32>,
    calls: Option<Vec<(String, u64)>>,
    calls_bytes: Option<u64>,
    has_reexports: bool,
    fingerprint: (u64, u64),
    digest: [u8; 32],
    read_at_ms: u64,
}

fn parse_file_unlocked(root: &Path, canonical_root: &Path, path: &Path, lang: &'static str) -> Result<Option<ParsedFile>, String> {
    #[cfg(test)]
    PARSED.with(|n| n.set(n.get() + 1));
    let relative = relative_to(root, path)?;
    let read_at_ms = wall_ms();
    let Some((bytes, fingerprint)) = read_observed(canonical_root, relative) else { return Ok(None) };
    let digest = digest_of(&bytes);
    Ok(Some(parsed_file_of(relative, path, bytes, digest, fingerprint, read_at_ms, lang)))
}

#[allow(clippy::too_many_arguments, reason = "one file's parsed fields before word-table interning")]
pub(super) fn parsed_file_of(
    relative: &Path,
    path: &Path,
    bytes: Vec<u8>,
    digest: [u8; 32],
    fingerprint: (u64, u64),
    read_at_ms: u64,
    lang: &'static str,
) -> ParsedFile {
    let rel = relative.to_string_lossy().replace('\\', "/");
    let (text, parse_error) = match String::from_utf8(bytes) {
        Ok(text) => (text, String::new()),
        Err(_) => (String::new(), "unsupported source encoding; file not indexed".to_string()),
    };
    let scan_lang = scan_lang_for_path(path);
    let extraction = match (scan_lang, parse_error.is_empty()) {
        (Some(scan), true) => outline::extract(&text, lang, scan),
        _ => outline::Extraction::default(),
    };
    let raw_calls = if parse_error.is_empty() { extraction.calls } else { None };
    let calls_bytes = raw_calls.as_ref().map(|calls| 24 + calls.iter().map(|c| 8 + call_bytes(c)).sum::<u64>());
    let calls = raw_calls.as_deref().map(|cs| pack_raw_calls(&extraction.symbols, cs));
    let has_reexports = parse_error.is_empty() && super::super::exports::text_has_reexports(lang, &text);
    let top_level_types = extract_top_level_types(&text, lang);
    let symbols = Symbols::from_extraction(&extraction.symbols, &extraction.symbol_decl_cols);
    ParsedFile {
        rel,
        lang,
        scan_lang,
        parse_error,
        symbols,
        raw_imports: extraction.imports,
        package_name: extraction.package_name,
        namespace_name: extraction.namespace_name,
        go_package_name: extraction.go_package_name,
        top_level_types,
        tokens: extraction.tokens,
        token_ident_counts: extraction.token_ident_counts,
        calls,
        calls_bytes,
        has_reexports,
        fingerprint,
        digest,
        read_at_ms,
    }
}

pub(super) fn finish_parsed_file(pf: ParsedFile, words: &mut Words, words_arc: &Arc<Mutex<Words>>) -> Record {
    let raw_counts = TokenCounts::from_counts(&pf.token_ident_counts);
    let (tokens, token_counts) = Origin::intern_tokens_with_counts_locked(words, pf.tokens.iter().map(String::as_str), &raw_counts);
    let calls = pf.calls.as_deref().map(|cs| Origin::intern_packed_calls_locked(words, cs));
    Record {
        rel: pf.rel,
        lang: pf.lang,
        scan_lang: pf.scan_lang,
        parse_error: pf.parse_error,
        symbols: pf.symbols,
        raw_imports: pf.raw_imports,
        package_name: pf.package_name,
        namespace_name: pf.namespace_name,
        go_package_name: pf.go_package_name,
        top_level_types: pf.top_level_types,
        tokens,
        token_counts,
        calls,
        calls_bytes: pf.calls_bytes,
        has_reexports: pf.has_reexports,
        fingerprint: Some(pf.fingerprint),
        digest: pf.digest,
        read_at_ms: pf.read_at_ms,
        weight: 0,
        words: words_arc.clone(),
    }
    .weigh()
}

/// Parses one file and drops its text: only what the graph keeps survives. `None`: the file could not be verified.
pub(super) fn parse_record(root: &Path, path: &Path, lang: &'static str, origin: &Origin) -> Result<Option<Record>, String> {
    let Some(pf) = parse_file_unlocked(root, &origin.canonical_root, path, lang)? else { return Ok(None) };
    let mut words = origin.words();
    Ok(Some(finish_parsed_file(pf, &mut words, &origin.words)))
}

pub(super) fn parse_entries(
    root: &Path,
    entries: &[Entry],
    indices: &[usize],
    origin: &Arc<Origin>,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<(usize, Slot)>, String> {
    let parse_one = |&idx: &usize| -> Result<(usize, Slot), String> {
        check_cancelled(cancel)?;
        let entry = &entries[idx];
        match parse_record(root, &entry.path, entry.lang, origin)? {
            Some(record) => Ok((idx, Slot::Node(Node::of(Arc::new(record), origin)))),
            None => Ok((idx, Slot::Unverified(entry.rel.clone()))),
        }
    };
    if indices.len() > 32 { indices.par_iter().map(parse_one).collect() } else { indices.iter().map(parse_one).collect() }
}

/// Every entry of a cold build with no disk cache, parsed largest first across the whole tree so heavy files start
/// immediately (zero tail stragglers), in source-byte-bounded batches (16 * MAX_FILE_BYTES = 32 MiB of source text) so
/// transient un-interned `ParsedFile` heap stays bounded on very large repos, interning each batch under one `Words`
/// lock acquisition.
pub(super) fn parse_all(root: &Path, entries: &[Entry], origin: &Arc<Origin>, cancel: Option<&AtomicBool>) -> Result<(Vec<Node>, Vec<String>), String> {
    let mut nodes = Vec::with_capacity(entries.len());
    let mut unverified = Vec::new();
    if entries.len() <= 32 {
        for entry in entries {
            check_cancelled(cancel)?;
            match parse_record(root, &entry.path, entry.lang, origin)? {
                Some(record) => nodes.push(Node::of(Arc::new(record), origin)),
                None => unverified.push(entry.rel.clone()),
            }
        }
        return Ok((nodes, unverified));
    }
    const BATCH_SOURCE_BYTES: u64 = 16 * MAX_FILE_BYTES;
    let mut order: Vec<usize> = (0..entries.len()).collect();
    order.sort_unstable_by_key(|&i| std::cmp::Reverse(entries[i].stamp.map_or(0, |(size, _)| size)));
    let mut slots: Vec<Option<Slot>> = (0..entries.len()).map(|_| None).collect();
    let mut start = 0usize;
    while start < order.len() {
        check_cancelled(cancel)?;
        let mut end = start;
        let mut batch_bytes = 0u64;
        while end < order.len() {
            let sz = entries[order[end]].stamp.map_or(0, |(size, _)| size);
            if end > start && batch_bytes.saturating_add(sz) > BATCH_SOURCE_BYTES {
                break;
            }
            batch_bytes = batch_bytes.saturating_add(sz);
            end += 1;
        }
        let parsed: Vec<(usize, Result<Option<ParsedFile>, String>)> = order[start..end]
            .par_iter()
            .map(|&i| {
                if is_cancelled(cancel) {
                    return (i, Err(CANCELLED_ERR.to_owned()));
                }
                let entry = &entries[i];
                (i, parse_file_unlocked(root, &origin.canonical_root, &entry.path, entry.lang))
            })
            .collect();
        check_cancelled(cancel)?;
        let mut words = origin.words();
        for (i, res) in parsed {
            match res? {
                Some(pf) => {
                    let record = finish_parsed_file(pf, &mut words, &origin.words);
                    slots[i] = Some(Slot::Node(Node::of(Arc::new(record), origin)));
                }
                None => slots[i] = Some(Slot::Unverified(entries[i].rel.clone())),
            }
        }
        start = end;
    }
    for slot in slots.into_iter().flatten() {
        match slot {
            Slot::Node(node) => nodes.push(node),
            Slot::Unverified(rel) => unverified.push(rel),
        }
    }
    Ok((nodes, unverified))
}

pub(super) use mixdog_rt::time::now_ms_u64 as wall_ms;
