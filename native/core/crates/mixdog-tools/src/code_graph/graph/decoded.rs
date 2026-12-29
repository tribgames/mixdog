//! Records decoded from the disk store adopted as nodes: remapped onto the word table, or verified against the
//! source first when another lifetime of the ledger wrote them.

use super::parse::{finish_parsed_file, parsed_file_of, relative_to, wall_ms};
use super::source::read_observed;
use super::*;

/// A record rebuilt from a streamed disk record, keeping packed symbols, token counts, compact
/// calls, and remapped word IDs directly without re-packing or per-token lock acquisitions.
#[allow(clippy::too_many_arguments, reason = "rebuilds one decoded record with pre-interned words")]
fn record_from_decoded(
    rec: DecodedRecord,
    tokens: Box<[u32]>,
    token_counts: TokenCounts,
    calls: Option<CompactCalls>,
    read_at_ms: u64,
    path: &Path,
    lang: &'static str,
    origin: &Origin,
) -> (Record, DecodedEdges) {
    let resolved_imports = rec.resolved_imports;
    let record = Record {
        lang,
        scan_lang: scan_lang_for_path(path),
        parse_error: rec.parse_error,
        symbols: rec.symbols,
        raw_imports: rec.raw_imports,
        package_name: rec.package_name,
        namespace_name: rec.namespace_name,
        go_package_name: rec.go_package_name,
        top_level_types: rec.top_level_types,
        tokens,
        token_counts,
        calls,
        calls_bytes: rec.calls_bytes,
        has_reexports: rec.has_reexports,
        fingerprint: Some((rec.size, rec.mtime_ns)),
        digest: rec.digest,
        read_at_ms,
        weight: 0,
        words: origin.words.clone(),
    }
    .weigh();
    (record, resolved_imports)
}

/// How many of the vouched snapshot records hold each of the snapshot's base words, as tokens or as callees.
pub(super) fn base_word_refs(records: &[(usize, DecodedRecord)], word_count: usize) -> Vec<u32> {
    let mut ref_counts = vec![0u32; word_count];
    for (_, rec) in records {
        let tokens: &[u32] = match &rec.tokens {
            DecodedTokens::Base(ids) => ids,
            DecodedTokens::Delta(_) => &[],
        };
        let callees: &[u32] = match &rec.calls {
            DecodedCalls::Base(calls) => calls.callees(),
            _ => &[],
        };
        for &id in tokens.iter().chain(callees) {
            if let Some(count) = ref_counts.get_mut(id as usize) {
                *count += 1;
            }
        }
    }
    ref_counts
}

/// A vouched snapshot record as a node of this generation, its base word ids moved onto the word table by `remap`.
pub(super) fn node_from_snapshot(mut rec: DecodedRecord, entry: &Entry, remap: &[u32], is_identity: bool, origin: &Arc<Origin>) -> (Node, DecodedEdges) {
    let old_counts = std::mem::take(&mut rec.token_counts);
    let (tokens, token_counts) = match std::mem::replace(&mut rec.tokens, DecodedTokens::Base(Box::new([]))) {
        DecodedTokens::Base(ids) => {
            if is_identity {
                (ids, old_counts)
            } else {
                let mut pairs: Vec<(u32, u32)> = ids.iter().enumerate().map(|(i, &id)| (remap[id as usize], old_counts.get(i))).collect();
                pairs.sort_unstable_by_key(|&(id, _)| id);
                let new_ids: Box<[u32]> = pairs.iter().map(|&(id, _)| id).collect();
                let raw_counts: Vec<u32> = pairs.iter().map(|&(_, c)| c).collect();
                (new_ids, TokenCounts::from_counts(&raw_counts))
            }
        }
        DecodedTokens::Delta(toks) => {
            let mut words = origin.words_write();
            Origin::intern_tokens_with_counts_locked(&mut words, toks.iter().map(String::as_str), |i| old_counts.get(i))
        }
    };
    let calls = match std::mem::replace(&mut rec.calls, DecodedCalls::None) {
        DecodedCalls::None => None,
        DecodedCalls::Base(mut compact) => {
            if !is_identity {
                compact.remap_callees(remap);
            }
            Some(compact)
        }
        DecodedCalls::Delta(groups) => {
            let mut words = origin.words_write();
            Some(Origin::intern_delta_calls_locked(&mut words, groups))
        }
    };
    let read_at_ms = rec.read_at_ms;
    let (record, resolved_imports) = record_from_decoded(rec, tokens, token_counts, calls, read_at_ms, &entry.path, entry.lang, origin);
    (Node::of(entry.rel.clone(), Arc::new(record), origin), resolved_imports)
}

/// The coarsest step a file system's modification time takes (FAT's two seconds).
const STAMP_STEP_MS: u64 = 2_000;

/// The cached file's stamp can only be the stamp of the bytes it was parsed from: it was last modified more than a step
/// of the file system's clock before those bytes were read, so any rewrite since moved the modification time on. A
/// record another lifetime wrote then stands on its stamp alone, as an index of git's does.
pub(super) fn settled_stamp(read_at_ms: u64, mtime_ns: u64) -> bool {
    read_at_ms > 0 && (mtime_ns / 1_000_000).saturating_add(STAMP_STEP_MS) < read_at_ms
}

/// The record of a cached file whose stamp does not vouch for it: another lifetime of the ledger wrote it and the stamp may
/// be the stamp of other bytes (a rewrite inside the clock's granularity that no notice of this lifetime covers), the stamp
/// moved on, or it is another checkout's copy. The source is read once, and the record stands when those bytes are the ones
/// it was parsed from; otherwise the bytes read are parsed (`false`). The edges come with it while its links are the cached
/// ones. `None`: the source could not be verified.
pub(super) fn verified_from_decoded(
    root: &Path,
    entry: &Entry,
    mut rec: DecodedRecord,
    base_words: &PackedWords,
    origin: &Origin,
) -> Result<Option<(Record, Option<DecodedEdges>, bool)>, String> {
    #[cfg(test)]
    VERIFIED_READS.with(|n| n.set(n.get() + 1));
    let relative = relative_to(root, &entry.path)?;
    let read_at_ms = wall_ms();
    let Some((bytes, fingerprint)) = read_observed(&origin.canonical_root, relative) else { return Ok(None) };
    let read = digest_of(&bytes);
    if read == rec.digest && Some(fingerprint) == entry.stamp {
        let old_counts = std::mem::take(&mut rec.token_counts);
        let (tokens, token_counts, calls) = {
            let mut words = origin.words_write();
            let (tokens, token_counts) = match std::mem::replace(&mut rec.tokens, DecodedTokens::Base(Box::new([]))) {
                DecodedTokens::Base(ids) => {
                    Origin::intern_tokens_with_counts_locked(&mut words, ids.iter().map(|&id| base_words.get(id as usize)), |i| old_counts.get(i))
                }
                DecodedTokens::Delta(toks) => Origin::intern_tokens_with_counts_locked(&mut words, toks.iter().map(String::as_str), |i| old_counts.get(i)),
            };
            let calls = match std::mem::replace(&mut rec.calls, DecodedCalls::None) {
                DecodedCalls::None => None,
                DecodedCalls::Base(compact) => {
                    let entries: Vec<CompactCall> = compact
                        .iter()
                        .map(|mut c| {
                            c.callee = words.acquire(base_words.get(c.callee as usize));
                            c
                        })
                        .collect();
                    Some(CompactCalls::from_entries(entries))
                }
                DecodedCalls::Delta(groups) => Some(Origin::intern_delta_calls_locked(&mut words, groups)),
            };
            (tokens, token_counts, calls)
        };
        (rec.size, rec.mtime_ns) = fingerprint;
        let (record, resolved_imports) = record_from_decoded(rec, tokens, token_counts, calls, read_at_ms, &entry.path, entry.lang, origin);
        return Ok(Some((record, Some(resolved_imports), true)));
    }
    #[cfg(test)]
    PARSED.with(|n| n.set(n.get() + 1));
    let pf = parsed_file_of(&entry.path, bytes, read, fingerprint, read_at_ms, entry.lang);
    let record = finish_parsed_file(pf, &mut origin.words_write(), &origin.words);
    let edges = links_alike(&rec, &record).then_some(rec.resolved_imports);
    Ok(Some((record, edges, false)))
}

/// Whether everything the resolver reads of a file is the same in the cached record and the new one: its edges, and
/// everyone's to it, still stand.
pub(super) fn links_alike(rec: &DecodedRecord, record: &Record) -> bool {
    rec.raw_imports == record.raw_imports
        && rec.package_name == record.package_name
        && rec.namespace_name == record.namespace_name
        && rec.top_level_types == record.top_level_types
}
