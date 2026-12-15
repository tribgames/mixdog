//! Sectioned binary snapshot (`.cgidx`) and append-only delta log (`.cglog`) for the code graph
//! disk cache (version `FORMAT_VERSION`).
//!
//! Layout of `<hash>.cgidx` (single-pass streamed write, seekable sectioned read):
//! - Header: magic `MDCGIDX\0`, version `u32`, root key, ledger epoch, receipts.
//! - Word table section: deduplicated live identifier tokens once per repository.
//! - Records section: per-file packed records with delta-varint token IDs and file-index edges.
//! - TOC section: per-file `(rel, size, mtime_ns, has_digest, digest, read_at_ms, offset, len)`.
//! - Links section: persisted resolver `ObservedInput`s for skipping re-linking when unchanged.
//! - Footer (72 bytes): section `(offset, len)` pairs + trailing magic `MDCGEND\0`.
//!
//! Layout of `<hash>.cglog` (append-only incremental delta frames):
//! - Repeated frames: `CGDL`, `frame_len`, version, key, epoch, receipts, `links_valid`,
//!   `removed_rels`, `upserted_files`, 4-byte SHA-256 prefix checksum, `DLEN`.
//!
//! On cold load, the reader inspects the TOC and overlays any valid `.cglog` frames, loads the
//! shared word table once, and streams only records whose `(size, mtime_ns)` still match disk
//! (skipping stale/deleted/overlaid records without decoding them).
//! On an incremental edit, flush appends one delta frame proportional to the changed files while
//! `log_bytes <= base_bytes` (and within the disk budget); once appending would exceed `base_bytes`,
//! flush compacts into a fresh `.cgidx` snapshot (giving <= 2x amortized write, space, and cold-read
//! amplification from one doubling rule).
#![allow(
    clippy::disallowed_types,
    clippy::disallowed_methods,
    reason = "every std::fs call here runs on a thread of the graph helper, never on an async worker (engine::GraphEngine)"
)]

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{self, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;

use mixdog_graph::resolve::ObservedInput;
use sha2::{Digest, Sha256};

#[cfg(test)]
use super::cache::CachedFile;
use super::cache::{Receipts, intern};
use super::graph::{Graph, Node, Words};
use super::symbols::{CompactCall, CompactCalls, Symbols, TokenCounts, read_varint, write_varint};

pub(super) const FORMAT_VERSION: u32 = 11;
const MAGIC_IDX: &[u8; 8] = b"MDCGIDX\0";
const MAGIC_END: &[u8; 8] = b"MDCGEND\0";
const FRAME_MAGIC: &[u8; 4] = b"CGDL";
const FRAME_END: &[u8; 4] = b"DLEN";
/// 8 x u64 section `(offset, len)` pairs (64 B) + 8-byte `MAGIC_END`.
const FOOTER_BYTES: u64 = 72;
/// 4-byte `FRAME_MAGIC` + 4-byte payload length + 4-byte SHA-256 prefix + 4-byte `FRAME_END`.
const FRAME_OVERHEAD_BYTES: u64 = 16;

/// Tracks which files changed relative to the previous persisted generation so flush can append
/// a bounded delta frame instead of rewriting the whole snapshot.
#[derive(Clone, Default)]
pub(super) struct PersistDelta {
    pub upserted_rels: Vec<String>,
    pub removed_rels: Vec<String>,
    /// True when untouched files' `resolved_imports` and resolver inputs remain valid.
    pub links_valid: bool,
}

impl PersistDelta {
    pub fn merge(&mut self, next: &PersistDelta) {
        let mut upserted: HashSet<String> = self.upserted_rels.iter().cloned().collect();
        let mut removed: HashSet<String> = self.removed_rels.iter().cloned().collect();
        for rel in &next.removed_rels {
            upserted.remove(rel);
            removed.insert(rel.clone());
        }
        for rel in &next.upserted_rels {
            removed.remove(rel);
            upserted.insert(rel.clone());
        }
        self.upserted_rels = upserted.into_iter().collect();
        self.removed_rels = removed.into_iter().collect();
        self.links_valid &= next.links_valid;
    }

    pub fn changed_count(&self) -> usize {
        self.upserted_rels.len() + self.removed_rels.len()
    }
}

/// Counting wrapper over `&mut dyn Write` so section byte offsets are tracked in one streaming pass.
struct CountingWrite<'a> {
    inner: &'a mut dyn Write,
    pos: u64,
}

impl<'a> CountingWrite<'a> {
    fn new(inner: &'a mut dyn Write) -> Self {
        Self { inner, pos: 0 }
    }

    fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
        self.inner.write_all(buf)?;
        self.pos += buf.len() as u64;
        Ok(())
    }
}

fn write_str(s: &str, out: &mut Vec<u8>) {
    write_varint(s.len() as u64, out);
    out.extend_from_slice(s.as_bytes());
}

fn read_str<'a>(bytes: &'a [u8], cursor: &mut usize) -> Option<&'a str> {
    let len = usize::try_from(read_varint(bytes, cursor)?).ok()?;
    let slice = bytes.get(*cursor..*cursor + len)?;
    *cursor += len;
    std::str::from_utf8(slice).ok()
}

fn write_str_list(items: &[String], out: &mut Vec<u8>) {
    write_varint(items.len() as u64, out);
    for item in items {
        write_str(item, out);
    }
}

fn read_str_list(bytes: &[u8], cursor: &mut usize) -> Option<Vec<String>> {
    let count = usize::try_from(read_varint(bytes, cursor)?).ok()?;
    // Each string takes at least 1 byte (its length varint).
    if count > bytes.len().saturating_sub(*cursor) {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        out.push(read_str(bytes, cursor)?.to_owned());
    }
    Some(out)
}

fn write_receipts(receipts: &Receipts, out: &mut Vec<u8>) {
    write_varint(receipts.len() as u64, out);
    for (id, rev) in receipts {
        write_str(id, out);
        out.extend_from_slice(&rev.to_le_bytes());
    }
}

fn read_receipts(bytes: &[u8], cursor: &mut usize) -> Option<Receipts> {
    let count = usize::try_from(read_varint(bytes, cursor)?).ok()?;
    // Each receipt takes at least 9 bytes (1-byte id length varint + 8-byte u64 revision).
    if count > bytes.len().saturating_sub(*cursor) / 9 {
        return None;
    }
    let mut receipts = Receipts::with_capacity(count);
    for _ in 0..count {
        let id = read_str(bytes, cursor)?.to_owned();
        let rev = read_u64(bytes, cursor)?;
        receipts.insert(id, rev);
    }
    Some(receipts)
}

fn read_u64(bytes: &[u8], cursor: &mut usize) -> Option<u64> {
    let value = u64::from_le_bytes(bytes.get(*cursor..*cursor + 8)?.try_into().ok()?);
    *cursor += 8;
    Some(value)
}

fn encode_header(key: &str, epoch: &str, receipts: &Receipts, out: &mut Vec<u8>) {
    out.extend_from_slice(MAGIC_IDX);
    out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    write_str(key, out);
    write_str(epoch, out);
    write_receipts(receipts, out);
}

/// The footer: the word table, records, TOC and links sections' `(offset, len)`, then `MAGIC_END`.
fn encode_footer(sections: [(u64, u64); 4], out: &mut Vec<u8>) {
    out.clear();
    for (offset, len) in sections {
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
    }
    out.extend_from_slice(MAGIC_END);
}

/// The fields a snapshot record and a delta-frame upsert share, ahead of their tokens.
struct RecordHead {
    parse_error: String,
    package_name: String,
    namespace_name: String,
    go_package_name: String,
    calls_bytes: Option<u64>,
    has_reexports: bool,
    raw_imports: Vec<String>,
    top_level_types: Vec<String>,
    symbols: Symbols,
}

fn encode_record_head(node: &Node, out: &mut Vec<u8>) {
    write_str(&node.parse_error, out);
    write_str(&node.package_name, out);
    write_str(&node.namespace_name, out);
    write_str(&node.go_package_name, out);
    out.push(u8::from(node.calls_bytes.is_some()) | (u8::from(node.has_reexports) << 1));
    if let Some(b) = node.calls_bytes {
        out.extend_from_slice(&b.to_le_bytes());
    }
    write_str_list(&node.raw_imports, out);
    write_str_list(&node.top_level_types, out);
    node.symbols.encode(out);
}

fn decode_record_head(bytes: &[u8], cursor: &mut usize) -> Option<RecordHead> {
    let parse_error = read_str(bytes, cursor)?.to_owned();
    let package_name = read_str(bytes, cursor)?.to_owned();
    let namespace_name = read_str(bytes, cursor)?.to_owned();
    let go_package_name = read_str(bytes, cursor)?.to_owned();
    let calls_tag = *bytes.get(*cursor)?;
    *cursor += 1;
    let calls_bytes = if (calls_tag & 1) != 0 { Some(read_u64(bytes, cursor)?) } else { None };
    Some(RecordHead {
        parse_error,
        package_name,
        namespace_name,
        go_package_name,
        calls_bytes,
        has_reexports: (calls_tag & 2) != 0,
        raw_imports: read_str_list(bytes, cursor)?,
        top_level_types: read_str_list(bytes, cursor)?,
        symbols: Symbols::decode(bytes, cursor, intern)?,
    })
}

fn write_delta_tokens(ids: &[u32], out: &mut Vec<u8>) {
    write_varint(ids.len() as u64, out);
    let mut prev = 0u32;
    for &id in ids {
        let delta = id.checked_sub(prev).expect("token ids sorted ascending");
        write_varint(u64::from(delta), out);
        prev = id;
    }
}

fn read_delta_tokens(bytes: &[u8], cursor: &mut usize, word_count: usize) -> Option<Box<[u32]>> {
    let count = usize::try_from(read_varint(bytes, cursor)?).ok()?;
    // Each delta varint takes at least 1 byte.
    if count > bytes.len().saturating_sub(*cursor) {
        return None;
    }
    let mut out = Vec::with_capacity(count);
    let mut prev = 0u32;
    for _ in 0..count {
        let delta = u32::try_from(read_varint(bytes, cursor)?).ok()?;
        let id = prev.checked_add(delta)?;
        if (id as usize) >= word_count {
            return None;
        }
        out.push(id);
        prev = id;
    }
    Some(out.into_boxed_slice())
}

struct TocEntry {
    rel: String,
    size: u64,
    mtime_ns: u64,
    has_digest: bool,
    digest: [u8; 32],
    read_at_ms: u64,
    record_offset: u64,
    record_len: u32,
}

struct SnapshotToc<'a> {
    rel: &'a str,
    size: u64,
    mtime_ns: u64,
    has_digest: bool,
    digest: [u8; 32],
    read_at_ms: u64,
    record_offset: u64,
    record_len: u32,
}

/// Streams a complete `Graph` snapshot into `out` as a sectioned `.cgidx` file.
pub(super) fn write_graph_snapshot(graph: &Graph, key: &str, epoch: &str, receipts: &Receipts, out: &mut dyn Write) -> io::Result<()> {
    const WORD_CHUNK_BYTES: usize = 256 * 1024;
    let mut writer = CountingWrite::new(out);
    let mut buf = Vec::new();

    encode_header(key, epoch, receipts, &mut buf);
    writer.write_all(&buf)?;

    let slot_count = graph.with_words(Words::slot_count);
    let mut remap: Vec<u32> = vec![u32::MAX; slot_count];
    let mut live_ids: Vec<u32> = Vec::new();
    for node in &graph.nodes {
        if node.fingerprint.is_none() {
            continue;
        }
        let calls = node.calls.as_ref().map(|calls| calls.callees()).unwrap_or_default();
        for &id in node.tokens.iter().chain(calls) {
            let slot = id as usize;
            if remap[slot] == u32::MAX {
                remap[slot] = live_ids.len() as u32;
                live_ids.push(id);
            }
        }
    }
    let word_table_offset = writer.pos;
    buf.clear();
    write_varint(live_ids.len() as u64, &mut buf);
    writer.write_all(&buf)?;
    let mut word_cursor = 0usize;
    while word_cursor < live_ids.len() {
        buf.clear();
        graph.with_words(|words| {
            while word_cursor < live_ids.len() {
                write_str(words.word(live_ids[word_cursor]), &mut buf);
                word_cursor += 1;
                if buf.len() >= WORD_CHUNK_BYTES {
                    break;
                }
            }
        });
        writer.write_all(&buf)?;
    }
    drop(live_ids);
    let word_table_len = writer.pos - word_table_offset;

    let mut node_to_toc: Vec<u32> = vec![u32::MAX; graph.nodes.len()];
    let mut persisted_count = 0u32;
    for (node_idx, node) in graph.nodes.iter().enumerate() {
        if node.fingerprint.is_some() {
            node_to_toc[node_idx] = persisted_count;
            persisted_count += 1;
        }
    }

    let records_offset = writer.pos;
    let mut toc: Vec<SnapshotToc<'_>> = Vec::with_capacity(persisted_count as usize);
    let mut remapped_tokens: Vec<(u32, u32)> = Vec::new();
    let mut token_ids_buf: Vec<u32> = Vec::new();
    let mut token_cnt_buf: Vec<u32> = Vec::new();
    let mut call_scratch: Vec<CompactCall> = Vec::new();
    let mut edge_indices: Vec<u32> = Vec::new();
    for (node_idx, node) in graph.nodes.iter().enumerate() {
        let Some((size, mtime_ns)) = node.fingerprint else { continue };
        buf.clear();
        encode_record_head(node, &mut buf);
        remapped_tokens.clear();
        remapped_tokens.extend(node.tokens.iter().enumerate().map(|(i, &id)| (remap[id as usize], node.token_counts.get(i))));
        remapped_tokens.sort_unstable_by_key(|&(id, _)| id);
        token_ids_buf.clear();
        token_cnt_buf.clear();
        for &(id, cnt) in &remapped_tokens {
            token_ids_buf.push(id);
            token_cnt_buf.push(cnt);
        }
        write_delta_tokens(&token_ids_buf, &mut buf);
        TokenCounts::encode_raw(&token_cnt_buf, &mut buf);
        match &node.calls {
            Some(calls) => {
                buf.push(1);
                calls.encode_base_with(&remap, &mut call_scratch, &mut buf);
            }
            None => buf.push(0),
        }
        // Resolved imports encoded as TOC file indices for compactness.
        edge_indices.clear();
        for &target_idx in graph.import_indices_of(node_idx) {
            let toc_idx = node_to_toc[target_idx as usize];
            if toc_idx != u32::MAX {
                edge_indices.push(toc_idx);
            }
        }
        write_varint(edge_indices.len() as u64, &mut buf);
        for &idx in &edge_indices {
            write_varint(u64::from(idx), &mut buf);
        }

        let record_offset = writer.pos;
        let record_len = u32::try_from(buf.len()).map_err(|_| io::Error::other("record exceeds u32"))?;
        writer.write_all(&buf)?;
        toc.push(SnapshotToc {
            rel: node.rel.as_str(),
            size,
            mtime_ns,
            has_digest: true,
            digest: node.digest,
            read_at_ms: node.read_at_ms,
            record_offset,
            record_len,
        });
    }
    drop(remap);
    drop(node_to_toc);
    let records_len = writer.pos - records_offset;

    let toc_offset = writer.pos;
    buf.clear();
    write_varint(toc.len() as u64, &mut buf);
    writer.write_all(&buf)?;
    for entry in &toc {
        buf.clear();
        write_str(entry.rel, &mut buf);
        buf.extend_from_slice(&entry.size.to_le_bytes());
        buf.extend_from_slice(&entry.mtime_ns.to_le_bytes());
        buf.push(u8::from(entry.has_digest));
        buf.extend_from_slice(&entry.digest);
        buf.extend_from_slice(&entry.read_at_ms.to_le_bytes());
        buf.extend_from_slice(&entry.record_offset.to_le_bytes());
        buf.extend_from_slice(&entry.record_len.to_le_bytes());
        writer.write_all(&buf)?;
    }
    let toc_len = writer.pos - toc_offset;

    let links_offset = writer.pos;
    buf.clear();
    let inputs = graph.observed_inputs();
    buf.push(1);
    write_varint(inputs.len() as u64, &mut buf);
    for input in inputs {
        input.encode(&mut buf);
    }
    writer.write_all(&buf)?;
    let links_len = writer.pos - links_offset;

    encode_footer([(word_table_offset, word_table_len), (records_offset, records_len), (toc_offset, toc_len), (links_offset, links_len)], &mut buf);
    debug_assert_eq!(buf.len() as u64, FOOTER_BYTES);
    writer.write_all(&buf)
}

/// Streams synthetic `CachedFile` records (used by unit tests) in the exact same `.cgidx` format.
#[cfg(test)]
pub(super) fn write_cached_files_snapshot(files: &[CachedFile], key: &str, epoch: &str, receipts: &Receipts, out: &mut dyn Write) -> io::Result<()> {
    let mut writer = CountingWrite::new(out);
    let mut buf = Vec::new();

    encode_header(key, epoch, receipts, &mut buf);
    writer.write_all(&buf)?;

    let mut word_map: HashMap<&str, u32> = HashMap::new();
    let mut word_list: Vec<&str> = Vec::new();
    for file in files {
        for tok in &file.tokens {
            if !word_map.contains_key(tok.as_str()) {
                let id = word_list.len() as u32;
                word_map.insert(tok.as_str(), id);
                word_list.push(tok.as_str());
            }
        }
    }
    let word_table_offset = writer.pos;
    buf.clear();
    write_varint(word_list.len() as u64, &mut buf);
    for w in &word_list {
        write_str(w, &mut buf);
    }
    writer.write_all(&buf)?;
    let word_table_len = writer.pos - word_table_offset;

    let records_offset = writer.pos;
    let mut toc: Vec<TocEntry> = Vec::with_capacity(files.len());
    let mut tok_ids: Vec<u32> = Vec::new();
    for file in files {
        buf.clear();
        write_str(&file.parse_error, &mut buf);
        write_str(&file.package_name, &mut buf);
        write_str(&file.namespace_name, &mut buf);
        write_str(&file.go_package_name, &mut buf);
        match file.calls_bytes {
            Some(b) => {
                buf.push(1);
                buf.extend_from_slice(&b.to_le_bytes());
            }
            None => buf.push(0),
        }
        write_str_list(&file.raw_imports, &mut buf);
        write_str_list(&file.top_level_types, &mut buf);
        let packed = Symbols::pack(file.symbols.iter().map(super::cache::CachedSymbol::view));
        packed.encode(&mut buf);
        tok_ids.clear();
        tok_ids.extend(file.tokens.iter().map(|t| word_map[t.as_str()]));
        tok_ids.sort_unstable();
        tok_ids.dedup();
        write_delta_tokens(&tok_ids, &mut buf);
        TokenCounts::zeros(tok_ids.len()).encode(&mut buf);
        buf.push(0); // calls = None for synthetic CachedFile test fixtures
        write_varint(0, &mut buf);

        let record_offset = writer.pos;
        let record_len = u32::try_from(buf.len()).map_err(|_| io::Error::other("record exceeds u32"))?;
        writer.write_all(&buf)?;
        let (has_digest, digest) = match super::graph::digest_from_hex(&file.digest) {
            Some(d) => (true, d),
            None => (false, [0u8; 32]),
        };
        toc.push(TocEntry {
            rel: file.rel.clone(),
            size: file.size,
            mtime_ns: file.mtime_ns,
            has_digest,
            digest,
            read_at_ms: file.read_at_ms,
            record_offset,
            record_len,
        });
    }
    let records_len = writer.pos - records_offset;

    let toc_offset = writer.pos;
    buf.clear();
    write_varint(toc.len() as u64, &mut buf);
    for entry in &toc {
        write_str(&entry.rel, &mut buf);
        buf.extend_from_slice(&entry.size.to_le_bytes());
        buf.extend_from_slice(&entry.mtime_ns.to_le_bytes());
        buf.push(u8::from(entry.has_digest));
        buf.extend_from_slice(&entry.digest);
        buf.extend_from_slice(&entry.read_at_ms.to_le_bytes());
        buf.extend_from_slice(&entry.record_offset.to_le_bytes());
        buf.extend_from_slice(&entry.record_len.to_le_bytes());
    }
    writer.write_all(&buf)?;
    let toc_len = writer.pos - toc_offset;

    let links_offset = writer.pos;
    writer.write_all(&[0])?;
    let links_len: u64 = 1;

    encode_footer([(word_table_offset, word_table_len), (records_offset, records_len), (toc_offset, toc_len), (links_offset, links_len)], &mut buf);
    writer.write_all(&buf)
}

/// Encodes one append-only delta frame for `.cglog` containing only the changed/removed files.
/// Returns `Ok(None)` as soon as the encoded frame would exceed `max_frame_bytes`, letting the
/// caller fall back to streaming a fresh compacted `.cgidx` snapshot without buffering unbounded
/// frames.
pub(super) fn encode_delta_frame(
    graph: &Graph,
    delta: &PersistDelta,
    key: &str,
    epoch: &str,
    receipts: &Receipts,
    max_frame_bytes: u64,
) -> io::Result<Option<Vec<u8>>> {
    let Some(max_payload_bytes) = max_frame_bytes.checked_sub(FRAME_OVERHEAD_BYTES) else {
        return Ok(None);
    };
    let max_frame_payload_end = 8u64.saturating_add(max_payload_bytes);
    let mut frame = Vec::new();
    frame.extend_from_slice(FRAME_MAGIC);
    frame.extend_from_slice(&0u32.to_le_bytes());

    frame.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    write_str(key, &mut frame);
    write_str(epoch, &mut frame);
    write_receipts(receipts, &mut frame);
    frame.push(u8::from(delta.links_valid));
    write_str_list(&delta.removed_rels, &mut frame);
    if frame.len() as u64 > max_frame_payload_end {
        return Ok(None);
    }

    let mut upserted_nodes: Vec<(usize, &Node)> = Vec::with_capacity(delta.upserted_rels.len());
    for rel in &delta.upserted_rels {
        if let Some(node_idx) = graph.node_index(rel) {
            let node = &graph.nodes[node_idx];
            if node.fingerprint.is_some() {
                upserted_nodes.push((node_idx, node));
            }
        }
    }
    write_varint(upserted_nodes.len() as u64, &mut frame);
    for (node_idx, node) in upserted_nodes {
        let Some((size, mtime_ns)) = node.fingerprint else { continue };
        write_str(&node.rel, &mut frame);
        frame.extend_from_slice(&size.to_le_bytes());
        frame.extend_from_slice(&mtime_ns.to_le_bytes());
        frame.push(1); // has_digest
        frame.extend_from_slice(&node.digest);
        frame.extend_from_slice(&node.read_at_ms.to_le_bytes());
        encode_record_head(node, &mut frame);
        graph.with_words(|words| {
            write_varint(node.tokens.len() as u64, &mut frame);
            for &id in node.tokens.iter() {
                write_str(words.word(id), &mut frame);
            }
            node.token_counts.encode(&mut frame);
            match &node.calls {
                Some(calls) => {
                    frame.push(1);
                    calls.encode_delta(|id| words.word(id), &mut frame);
                }
                None => frame.push(0),
            }
        });
        let imports = graph.import_rels_of(node_idx);
        write_varint(imports.len() as u64, &mut frame);
        for rel in imports {
            write_str(rel, &mut frame);
        }
        if frame.len() as u64 > max_frame_payload_end {
            return Ok(None);
        }
    }
    let payload_len = frame.len() - 8;
    if payload_len as u64 > max_payload_bytes {
        return Ok(None);
    }

    let frame_len = u32::try_from(payload_len).map_err(|_| io::Error::other("delta frame exceeds u32"))?;
    frame[4..8].copy_from_slice(&frame_len.to_le_bytes());
    let digest = Sha256::digest(&frame[8..]);
    frame.extend_from_slice(&digest[..4]);
    frame.extend_from_slice(FRAME_END);
    Ok(Some(frame))
}

/// Flat contiguous word buffer decoded from a `.cgidx` snapshot's word table section:
/// 2 allocations (`text` + `spans`) instead of one `String` per unique word.
pub(super) struct PackedWords {
    text: String,
    spans: Vec<(u32, u32)>,
}

impl PackedWords {
    pub(super) fn len(&self) -> usize {
        self.spans.len()
    }

    pub(super) fn get(&self, id: usize) -> &str {
        let (at, len) = self.spans[id];
        &self.text[at as usize..(at + len) as usize]
    }
}

/// Persisted forward import edges decoded from either a base `.cgidx` snapshot (dense TOC indices,
/// avoiding per-edge `String` clones on cold load) or a `.cglog` delta frame (owned relative paths).
pub(super) enum DecodedEdges {
    Base(Box<[u32]>),
    Delta(Vec<String>),
}

/// Decoded file record streamed from `.cgidx` or `.cglog`, ready to turn into a `Record` without
/// allocating an intermediate JSON or `CachedFile` representation.
pub(super) struct DecodedRecord {
    pub size: u64,
    pub mtime_ns: u64,
    pub has_digest: bool,
    pub digest: [u8; 32],
    pub read_at_ms: u64,
    pub parse_error: String,
    pub symbols: Symbols,
    pub raw_imports: Vec<String>,
    pub package_name: String,
    pub namespace_name: String,
    pub go_package_name: String,
    pub top_level_types: Vec<String>,
    pub calls_bytes: Option<u64>,
    pub has_reexports: bool,
    /// Either already-mapped IDs into the base snapshot's shared word table (`Base`), or owned
    /// token strings from a delta log frame (`Delta`).
    pub tokens: DecodedTokens,
    pub token_counts: TokenCounts,
    pub calls: DecodedCalls,
    pub resolved_imports: DecodedEdges,
}

pub(super) enum DecodedTokens {
    Base(Box<[u32]>),
    Delta(Vec<String>),
}

pub(super) enum DecodedCalls {
    None,
    Base(CompactCalls),
    Delta(Vec<(String, Vec<CompactCall>)>),
}

/// What a streamed load of `.cgidx` + `.cglog` yields.
pub(super) struct StreamedSnapshot {
    /// Shared words from the base snapshot, packed in one contiguous buffer (`0..words.len()`).
    pub base_words: PackedWords,
    /// TOC relative paths in base snapshot TOC index order (for resolving `DecodedEdges::Base`).
    pub toc_rels: Vec<String>,
    /// Matched records by `rel` (only files requested by the caller whose stamp & digest match).
    pub records: HashMap<String, DecodedRecord>,
    /// Total live files represented by the snapshot + delta log (for `unchanged` detection).
    pub total_files: usize,
    pub receipts: Receipts,
    pub foreign: bool,
    /// Persisted resolver observations when all persisted `resolved_imports` are coherent.
    pub persisted_inputs: Option<Vec<ObservedInput>>,
}

struct DeltaOverlay {
    epoch: String,
    receipts: Receipts,
    removed: HashSet<String>,
    upserted: HashMap<String, DecodedRecord>,
    links_valid: bool,
}

fn read_delta_log(log_path: &Path, expected_key: &str) -> Option<DeltaOverlay> {
    let file = File::open(log_path).ok()?;
    let file_len = file.metadata().ok()?.len();
    if file_len == 0 {
        return None;
    }
    let mut reader = BufReader::new(file);
    let mut overlay: Option<DeltaOverlay> = None;
    let mut pos = 0u64;
    let mut hdr = [0u8; 8];
    let mut tail = [0u8; 8];
    let mut payload = Vec::new();
    while pos + FRAME_OVERHEAD_BYTES <= file_len {
        if reader.read_exact(&mut hdr).is_err() || &hdr[..4] != FRAME_MAGIC {
            break;
        }
        let len = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as usize;
        if pos + 8 + len as u64 + 8 > file_len {
            break;
        }
        payload.resize(len, 0);
        if reader.read_exact(&mut payload).is_err() || reader.read_exact(&mut tail).is_err() {
            break;
        }
        if &tail[4..8] != FRAME_END {
            break;
        }
        let digest = Sha256::digest(&payload);
        if digest[..4] != tail[..4] {
            break;
        }
        pos += 8 + len as u64 + 8;

        let mut cur = 0usize;
        let version = u32::from_le_bytes(payload.get(cur..cur + 4)?.try_into().ok()?);
        cur += 4;
        if version != FORMAT_VERSION {
            return None;
        }
        let key = read_str(&payload, &mut cur)?;
        if key != expected_key {
            return None;
        }
        let epoch = read_str(&payload, &mut cur)?.to_owned();
        let receipts = read_receipts(&payload, &mut cur)?;
        let links_valid = *payload.get(cur)? != 0;
        cur += 1;
        let removed_rels = read_str_list(&payload, &mut cur)?;
        let upserted_count = usize::try_from(read_varint(&payload, &mut cur)?).ok()?;
        let state = overlay.get_or_insert_with(|| DeltaOverlay {
            epoch: String::new(),
            receipts: Receipts::new(),
            removed: HashSet::new(),
            upserted: HashMap::new(),
            links_valid: true,
        });
        state.epoch = epoch;
        state.receipts = receipts;
        state.links_valid &= links_valid;
        for rel in removed_rels {
            state.upserted.remove(&rel);
            state.removed.insert(rel);
        }
        for _ in 0..upserted_count {
            let rel = read_str(&payload, &mut cur)?.to_owned();
            let size = read_u64(&payload, &mut cur)?;
            let mtime_ns = read_u64(&payload, &mut cur)?;
            let has_digest = *payload.get(cur)? != 0;
            cur += 1;
            let digest: [u8; 32] = payload.get(cur..cur + 32)?.try_into().ok()?;
            cur += 32;
            let read_at_ms = read_u64(&payload, &mut cur)?;
            let RecordHead { parse_error, package_name, namespace_name, go_package_name, calls_bytes, has_reexports, raw_imports, top_level_types, symbols } =
                decode_record_head(&payload, &mut cur)?;
            let tokens = read_str_list(&payload, &mut cur)?;
            let token_counts = TokenCounts::decode(&payload, &mut cur, tokens.len())?;
            let has_calls = *payload.get(cur)?;
            cur += 1;
            let calls = if has_calls != 0 { DecodedCalls::Delta(CompactCalls::decode_delta(&payload, &mut cur)?) } else { DecodedCalls::None };
            let resolved_imports = read_str_list(&payload, &mut cur)?;
            state.removed.remove(&rel);
            state.upserted.insert(
                rel,
                DecodedRecord {
                    size,
                    mtime_ns,
                    has_digest,
                    digest,
                    read_at_ms,
                    parse_error,
                    symbols,
                    raw_imports,
                    package_name,
                    namespace_name,
                    go_package_name,
                    top_level_types,
                    calls_bytes,
                    has_reexports,
                    tokens: DecodedTokens::Delta(tokens),
                    token_counts,
                    calls,
                    resolved_imports: DecodedEdges::Delta(resolved_imports),
                },
            );
        }
    }
    overlay
}

pub(super) type FileFilter<'a> = &'a dyn Fn(&str, u64, u64, bool) -> bool;

/// Streams a root's `.cgidx` snapshot (plus optional `.cglog` overlay), decoding ONLY files whose
/// `(rel, size, mtime_ns)` are accepted by `want_file` (pass `None` to decode every live file).
pub(super) fn stream_snapshot(
    idx_path: &Path,
    log_path: &Path,
    expected_key: &str,
    ledger_epoch: &str,
    want_file: Option<FileFilter<'_>>,
) -> Option<StreamedSnapshot> {
    let mut file = File::open(idx_path).ok()?;
    let file_len = file.metadata().ok()?.len();
    if file_len < FOOTER_BYTES + 12 {
        return None;
    }

    file.seek(SeekFrom::Start(file_len - FOOTER_BYTES)).ok()?;
    let mut footer = [0u8; FOOTER_BYTES as usize];
    file.read_exact(&mut footer).ok()?;
    if &footer[64..72] != MAGIC_END {
        return None;
    }
    let u64_at = |at: usize| u64::from_le_bytes(footer[at..at + 8].try_into().unwrap());
    let word_table_offset = u64_at(0);
    let word_table_len = u64_at(8);
    let records_offset = u64_at(16);
    let records_len = u64_at(24);
    let toc_offset = u64_at(32);
    let toc_len = u64_at(40);
    let links_offset = u64_at(48);
    let links_len = u64_at(56);

    let data_end = file_len - FOOTER_BYTES;
    if word_table_offset.checked_add(word_table_len)? > data_end
        || records_offset.checked_add(records_len)? > data_end
        || toc_offset.checked_add(toc_len)? > data_end
        || links_offset.checked_add(links_len)? > data_end
    {
        return None;
    }

    file.seek(SeekFrom::Start(0)).ok()?;
    let header_len = usize::try_from(word_table_offset).ok()?;
    let mut header_bytes = vec![0u8; header_len];
    file.read_exact(&mut header_bytes).ok()?;
    if header_bytes.get(..8)? != MAGIC_IDX {
        return None;
    }
    let version = u32::from_le_bytes(header_bytes.get(8..12)?.try_into().ok()?);
    if version != FORMAT_VERSION {
        return None;
    }
    let mut cur = 12usize;
    let key = read_str(&header_bytes, &mut cur)?;
    if key != expected_key {
        return None;
    }
    let mut epoch = read_str(&header_bytes, &mut cur)?.to_owned();
    let mut receipts = read_receipts(&header_bytes, &mut cur)?;
    drop(header_bytes);

    file.seek(SeekFrom::Start(toc_offset)).ok()?;
    let mut toc_bytes = vec![0u8; usize::try_from(toc_len).ok()?];
    file.read_exact(&mut toc_bytes).ok()?;
    let mut cur = 0usize;
    let toc_count = usize::try_from(read_varint(&toc_bytes, &mut cur)?).ok()?;
    // Each TOC entry takes at least 70 bytes (1-byte rel len + 8+8+1+32+8+8+4 fixed fields).
    if toc_count > toc_bytes.len().saturating_sub(cur) / 70 {
        return None;
    }
    let mut toc: Vec<TocEntry> = Vec::with_capacity(toc_count);
    for _ in 0..toc_count {
        let rel = read_str(&toc_bytes, &mut cur)?.to_owned();
        let size = read_u64(&toc_bytes, &mut cur)?;
        let mtime_ns = read_u64(&toc_bytes, &mut cur)?;
        let has_digest = *toc_bytes.get(cur)? != 0;
        cur += 1;
        let digest: [u8; 32] = toc_bytes.get(cur..cur + 32)?.try_into().ok()?;
        cur += 32;
        let read_at_ms = read_u64(&toc_bytes, &mut cur)?;
        let record_offset = read_u64(&toc_bytes, &mut cur)?;
        let record_len = u32::from_le_bytes(toc_bytes.get(cur..cur + 4)?.try_into().ok()?);
        cur += 4;
        if record_offset < records_offset || record_offset.checked_add(u64::from(record_len))? > records_offset + records_len {
            return None;
        }
        toc.push(TocEntry { rel, size, mtime_ns, has_digest, digest, read_at_ms, record_offset, record_len });
    }
    drop(toc_bytes);

    let overlay = read_delta_log(log_path, expected_key);
    let mut links_valid = true;
    let mut removed: HashSet<String> = HashSet::new();
    let mut upserted: HashMap<String, DecodedRecord> = HashMap::new();
    if let Some(ov) = overlay {
        epoch = ov.epoch;
        receipts = ov.receipts;
        removed = ov.removed;
        upserted = ov.upserted;
        links_valid = ov.links_valid;
    }
    let foreign = epoch != ledger_epoch;
    if foreign {
        receipts.clear();
    }

    // Count total live files across base + overlay.
    let mut live_base_count = 0usize;
    for entry in &toc {
        if !removed.contains(&entry.rel) && !upserted.contains_key(&entry.rel) {
            live_base_count += 1;
        }
    }
    let total_files = live_base_count + upserted.len();

    file.seek(SeekFrom::Start(word_table_offset)).ok()?;
    let mut word_bytes = vec![0u8; usize::try_from(word_table_len).ok()?];
    file.read_exact(&mut word_bytes).ok()?;
    let mut cur = 0usize;
    let word_count = usize::try_from(read_varint(&word_bytes, &mut cur)?).ok()?;
    if word_count > word_bytes.len().saturating_sub(cur) {
        return None;
    }
    let mut text = String::with_capacity(word_bytes.len().saturating_sub(cur).saturating_sub(word_count));
    let mut spans = Vec::with_capacity(word_count);
    for _ in 0..word_count {
        let word = read_str(&word_bytes, &mut cur)?;
        let at = u32::try_from(text.len()).ok()?;
        let len = u32::try_from(word.len()).ok()?;
        text.push_str(word);
        spans.push((at, len));
    }
    drop(word_bytes);
    let base_words = PackedWords { text, spans };

    let mut records: HashMap<String, DecodedRecord> = HashMap::with_capacity(total_files);
    let mut reader = BufReader::new(file);
    let mut stream_pos = u64::MAX;
    let mut rec_buf: Vec<u8> = Vec::new();
    for entry in &toc {
        if removed.contains(&entry.rel) || upserted.contains_key(&entry.rel) {
            continue;
        }
        if let Some(filter) = want_file
            && !filter(&entry.rel, entry.size, entry.mtime_ns, entry.has_digest)
        {
            continue;
        }
        if stream_pos != entry.record_offset {
            reader.seek(SeekFrom::Start(entry.record_offset)).ok()?;
            stream_pos = entry.record_offset;
        }
        rec_buf.resize(entry.record_len as usize, 0);
        reader.read_exact(&mut rec_buf).ok()?;
        stream_pos += u64::from(entry.record_len);

        let mut cur = 0usize;
        let RecordHead { parse_error, package_name, namespace_name, go_package_name, calls_bytes, has_reexports, raw_imports, top_level_types, symbols } =
            decode_record_head(&rec_buf, &mut cur)?;
        let tokens = read_delta_tokens(&rec_buf, &mut cur, word_count)?;
        let token_counts = TokenCounts::decode(&rec_buf, &mut cur, tokens.len())?;
        let has_calls = *rec_buf.get(cur)?;
        cur += 1;
        let calls = if has_calls != 0 { DecodedCalls::Base(CompactCalls::decode_base(&rec_buf, &mut cur, word_count)?) } else { DecodedCalls::None };
        let edge_count = usize::try_from(read_varint(&rec_buf, &mut cur)?).ok()?;
        if edge_count > rec_buf.len().saturating_sub(cur) {
            return None;
        }
        let mut edge_ids = Vec::with_capacity(edge_count);
        for _ in 0..edge_count {
            let idx = usize::try_from(read_varint(&rec_buf, &mut cur)?).ok()?;
            if idx >= toc.len() {
                return None;
            }
            edge_ids.push(u32::try_from(idx).ok()?);
        }
        records.insert(
            entry.rel.clone(),
            DecodedRecord {
                size: entry.size,
                mtime_ns: entry.mtime_ns,
                has_digest: entry.has_digest,
                digest: entry.digest,
                read_at_ms: entry.read_at_ms,
                parse_error,
                symbols,
                raw_imports,
                package_name,
                namespace_name,
                go_package_name,
                top_level_types,
                calls_bytes,
                has_reexports,
                tokens: DecodedTokens::Base(tokens),
                token_counts,
                calls,
                resolved_imports: DecodedEdges::Base(edge_ids.into_boxed_slice()),
            },
        );
    }

    // Apply overlaid delta records
    for (rel, rec) in upserted {
        if let Some(filter) = want_file
            && !filter(&rel, rec.size, rec.mtime_ns, rec.has_digest)
        {
            continue;
        }
        records.insert(rel, rec);
    }

    let toc_rels: Vec<String> = toc.into_iter().map(|entry| entry.rel).collect();

    let mut persisted_inputs = None;
    if links_valid && links_len > 0 {
        let mut file = reader.into_inner();
        if file.seek(SeekFrom::Start(links_offset)).is_ok() {
            let mut link_bytes = vec![0u8; usize::try_from(links_len).ok()?];
            if file.read_exact(&mut link_bytes).is_ok() && link_bytes.first() == Some(&1) {
                let mut cur = 1usize;
                if let Some(count) = read_varint(&link_bytes, &mut cur)
                    .and_then(|c| usize::try_from(c).ok())
                    // Each ObservedInput takes at least 6 bytes (4-byte path len + 1-byte tag + 1-byte payload).
                    .filter(|&c| c <= link_bytes.len().saturating_sub(cur) / 6)
                {
                    let mut inputs = Vec::with_capacity(count);
                    let mut ok = true;
                    for _ in 0..count {
                        if let Some(obs) = ObservedInput::decode(&link_bytes, &mut cur) {
                            inputs.push(obs);
                        } else {
                            ok = false;
                            break;
                        }
                    }
                    if ok {
                        persisted_inputs = Some(inputs);
                    }
                }
            }
        }
    }

    Some(StreamedSnapshot { base_words, toc_rels, records, total_files, receipts, foreign, persisted_inputs })
}

/// Test helper: clears `has_digest` for every entry in `<hash>.cgidx` TOC to simulate records
/// written without digests.
#[cfg(test)]
pub(super) fn strip_digests_in_idx(idx_path: &Path) {
    let mut bytes = std::fs::read(idx_path).unwrap();
    let len = bytes.len() as u64;
    let footer_start = (len - FOOTER_BYTES) as usize;
    let toc_offset = u64::from_le_bytes(bytes[footer_start + 32..footer_start + 40].try_into().unwrap()) as usize;
    let mut cur = toc_offset;
    let count = usize::try_from(read_varint(&bytes, &mut cur).unwrap()).unwrap();
    for _ in 0..count {
        let rel_len = usize::try_from(read_varint(&bytes, &mut cur).unwrap()).unwrap();
        cur += rel_len;
        cur += 16; // size + mtime_ns
        bytes[cur] = 0; // has_digest = false
        cur += 1;
        bytes[cur..cur + 32].fill(0);
        cur += 32 + 8 + 8 + 4; // digest + read_at_ms + record_offset + record_len
    }
    std::fs::write(idx_path, bytes).unwrap();
}

/// Test helper: replaces one exact symbol name in `<hash>.cgidx` records (same UTF-8 byte length)
/// so a test can verify an unchanged file is served from the disk cache rather than re-parsed.
#[cfg(test)]
pub(super) fn patch_symbol_text_in_idx(idx_path: &Path, from: &str, to: &str) {
    assert_eq!(from.len(), to.len(), "in-place patch requires equal byte length");
    let mut bytes = std::fs::read(idx_path).unwrap();
    let len = bytes.len() as u64;
    let footer_start = (len - FOOTER_BYTES) as usize;
    let records_offset = u64::from_le_bytes(bytes[footer_start + 16..footer_start + 24].try_into().unwrap()) as usize;
    let records_len = u64::from_le_bytes(bytes[footer_start + 24..footer_start + 32].try_into().unwrap()) as usize;
    let slice = &mut bytes[records_offset..records_offset + records_len];
    let needle = from.as_bytes();
    let mut patched = false;
    for at in 0..=slice.len().saturating_sub(needle.len()) {
        if &slice[at..at + needle.len()] == needle {
            slice[at..at + needle.len()].copy_from_slice(to.as_bytes());
            patched = true;
            break;
        }
    }
    assert!(patched, "symbol text `{from}` not found in records section");
    std::fs::write(idx_path, bytes).unwrap();
}
