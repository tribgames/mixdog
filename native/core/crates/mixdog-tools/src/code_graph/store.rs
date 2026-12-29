//! Sectioned binary snapshot (`.cgidx`) and append-only delta log (`.cglog`) for the code graph
//! disk cache (version `FORMAT_VERSION`).
//!
//! Layout of `<hash>.cgidx` (single-pass streamed write, sectioned read; each section one zstd frame):
//! - Header (plain): magic `MDCGIDX\0`, version `u32`, snapshot id, root key, ledger epoch, receipts.
//! - Word table section: deduplicated live identifier tokens once per repository.
//! - Records section: per-file packed records with delta-varint token IDs and file-index edges.
//! - TOC section: per-file `(rel, size, mtime_ns, has_digest, digest, read_at_ms, offset, len)`, the offset into the
//!   decompressed records.
//! - Links section: persisted resolver `ObservedInput`s for skipping re-linking when unchanged.
//! - Footer (104 bytes): section `(offset, len)` pairs, the SHA-256 of everything before it, magic `MDCGEND\0`.
//!
//! Layout of `<hash>.cglog` (append-only incremental delta frames):
//! - Repeated frames: `CGDL`, `frame_len`, the zstd frame of (version, id of the snapshot it continues, key, epoch,
//!   receipts, `removed_rels`, `upserted_files`, the links when they changed), 4-byte SHA-256 prefix checksum, `DLEN`.
//!
//! Of a graph of 11,548 files (44.8 MB plain) the records are 87%, the words 9%, the TOC 3%; zstd level 3 leaves 47%
//! of it, level 1 52%, level 9 44% at eleven times level 3's time.
//!
//! `PLAIN_VERSION`, the format before the sections were compressed, is still read, never written: its footer has no digest,
//! and its log no snapshot id.
//!
//! On cold load, the reader checks the digest, overlays the log's frames up to the first that is damaged or continues
//! another snapshot, loads the shared word table once, and decodes only the records the caller asks for. What it read of the
//! log ([`StoredAt`]) is what the next frame may be appended to: when the disk holds anything else, the graph is written whole.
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
use std::sync::{Arc, OnceLock};

use mixdog_graph::resolve::ObservedInput;
use sha2::{Digest, Sha256};

#[cfg(test)]
use super::cache::CachedFile;
use super::cache::{Receipts, intern};
use super::graph::{Graph, Node, Words};
use super::symbols::{CompactCall, CompactCalls, Symbols, TokenCounts, read_varint, write_varint};

pub(super) const FORMAT_VERSION: u32 = 12;
pub(super) const PLAIN_VERSION: u32 = 11;
const ZSTD_LEVEL: i32 = 3;
const MAGIC_IDX: &[u8; 8] = b"MDCGIDX\0";
const MAGIC_END: &[u8; 8] = b"MDCGEND\0";
const FRAME_MAGIC: &[u8; 4] = b"CGDL";
const FRAME_END: &[u8; 4] = b"DLEN";
/// 4 x `u64` section `(offset, len)` pairs.
const PLACES_BYTES: u64 = 64;
/// The pairs + the SHA-256 of all before it + `MAGIC_END`.
const FOOTER_BYTES: u64 = PLACES_BYTES + 32 + 8;
/// The pairs + `MAGIC_END`.
const PLAIN_FOOTER_BYTES: u64 = PLACES_BYTES + 8;
/// 4-byte `FRAME_MAGIC` + 4-byte payload length + 4-byte SHA-256 prefix + 4-byte `FRAME_END`.
const FRAME_OVERHEAD_BYTES: u64 = 16;

/// Names one written `.cgidx`: a log frame continues the snapshot whose id it carries and no other.
pub(super) type SnapshotId = [u8; 16];

/// Tracks which files changed relative to the previous persisted generation so flush can append
/// a bounded delta frame instead of rewriting the whole snapshot.
#[derive(Clone, Default)]
pub(super) struct PersistDelta {
    /// Where the disk holds the graph the changes were made to.
    pub from: StoredCell,
    pub upserted_rels: Vec<String>,
    pub removed_rels: Vec<String>,
    /// `Some` when the import links were made again: the files, not upserted, whose edges are no longer what they were. The
    /// resolver inputs go with them.
    pub relinked_rels: Option<Vec<String>>,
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
        if let Some(next) = &next.relinked_rels {
            let mut relinked: HashSet<String> = self.relinked_rels.take().unwrap_or_default().into_iter().collect();
            relinked.extend(next.iter().cloned());
            self.relinked_rels = Some(relinked.into_iter().collect());
        }
    }

    /// The disk already holds this generation.
    pub fn is_empty(&self) -> bool {
        self.upserted_rels.is_empty() && self.removed_rels.is_empty() && self.relinked_rels.is_none()
    }
}

/// Where the disk holds a graph, set once it does.
pub(super) type StoredCell = Arc<OnceLock<StoredAt>>;

/// Counting and hashing wrapper over `&mut dyn Write`, so a snapshot's section offsets and digest come of one streaming pass.
struct CountingWrite<'a> {
    inner: &'a mut dyn Write,
    pos: u64,
    sum: Sha256,
}

impl<'a> CountingWrite<'a> {
    fn new(inner: &'a mut dyn Write) -> Self {
        Self { inner, pos: 0, sum: Sha256::new() }
    }

    /// Writes one compressed section, `fill` its content; its `(offset, len)`.
    fn section(&mut self, fill: impl FnOnce(&mut dyn Write) -> io::Result<()>) -> io::Result<(u64, u64)> {
        let start = self.pos;
        let mut packed = zstd::Encoder::new(&mut *self, ZSTD_LEVEL)?;
        fill(&mut packed)?;
        packed.finish()?;
        Ok((start, self.pos - start))
    }

    /// Writes the footer.
    fn finish(mut self, sections: [(u64, u64); 4]) -> io::Result<()> {
        let mut places = Vec::with_capacity(PLACES_BYTES as usize);
        encode_places(sections, &mut places);
        self.write_all(&places)?;
        self.inner.write_all(&self.sum.finalize())?;
        self.inner.write_all(MAGIC_END)
    }
}

impl Write for CountingWrite<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let written = self.inner.write(buf)?;
        self.pos += written as u64;
        self.sum.update(&buf[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn write_str(s: &str, out: &mut Vec<u8>) {
    write_varint(s.len() as u64, out);
    out.extend_from_slice(s.as_bytes());
}

fn read_str<'a>(bytes: &'a [u8], cursor: &mut usize) -> Option<&'a str> {
    let len = usize::try_from(read_varint(bytes, cursor)?).ok()?;
    let slice = bytes.get(*cursor..cursor.checked_add(len)?)?;
    *cursor += len;
    std::str::from_utf8(slice).ok()
}

fn write_str_list<S: AsRef<str>>(items: &[S], out: &mut Vec<u8>) {
    write_varint(items.len() as u64, out);
    for item in items {
        write_str(item.as_ref(), out);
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

fn write_inputs(inputs: &[ObservedInput], out: &mut Vec<u8>) {
    write_varint(inputs.len() as u64, out);
    for input in inputs {
        input.encode(out);
    }
}

fn read_inputs(bytes: &[u8], cursor: &mut usize) -> Option<Vec<ObservedInput>> {
    let count = usize::try_from(read_varint(bytes, cursor)?).ok()?;
    // Each ObservedInput takes at least 6 bytes (4-byte path len + 1-byte tag + 1-byte payload).
    if count > bytes.len().saturating_sub(*cursor) / 6 {
        return None;
    }
    (0..count).map(|_| ObservedInput::decode(bytes, cursor)).collect()
}

fn encode_header(key: &str, epoch: &str, receipts: &Receipts, out: &mut Vec<u8>) {
    out.extend_from_slice(MAGIC_IDX);
    out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    out.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    write_str(key, out);
    write_str(epoch, out);
    write_receipts(receipts, out);
}

/// A state of a root's disk copy: the snapshot, and how much of its log. A delta may be appended to the one its graph was
/// made from and to no other.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct StoredAt {
    pub id: SnapshotId,
    pub log_len: u64,
    /// The last frame's checksum: of two processes each may have ended the log at one length with a frame of its own.
    last_sum: [u8; 4],
}

impl StoredAt {
    /// The snapshot at `idx_path` with no log; `None` when there is none of this version.
    pub(super) fn snapshot(idx_path: &Path) -> Option<Self> {
        let mut head = [0u8; 28];
        File::open(idx_path).ok()?.read_exact(&mut head).ok()?;
        let id = (&head[..8] == MAGIC_IDX && head[8..12] == FORMAT_VERSION.to_le_bytes()).then(|| head[12..].try_into().expect("16 bytes"))?;
        Some(Self { id, log_len: 0, last_sum: [0; 4] })
    }

    /// What lies on the disk now, whatever its log holds.
    pub(super) fn on_disk(idx_path: &Path, log_path: &Path) -> Option<Self> {
        let mut at = Self::snapshot(idx_path)?;
        let mut log = match File::open(log_path) {
            Ok(log) => log,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Some(at),
            Err(_) => return None,
        };
        at.log_len = log.metadata().ok()?.len();
        if at.log_len >= FRAME_OVERHEAD_BYTES {
            log.seek(SeekFrom::End(-8)).ok()?;
            log.read_exact(&mut at.last_sum).ok()?;
        }
        Some(at)
    }

    /// This state with `frame` appended.
    pub(super) fn and(self, frame: &[u8]) -> Self {
        let sum = &frame[frame.len() - 8..frame.len() - 4];
        Self { log_len: self.log_len + frame.len() as u64, last_sum: sum.try_into().expect("4 bytes"), ..self }
    }
}

/// The word table, records, TOC and links sections' `(offset, len)`.
fn encode_places(sections: [(u64, u64); 4], out: &mut Vec<u8>) {
    for (offset, len) in sections {
        out.extend_from_slice(&offset.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
    }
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

struct TocEntry<R> {
    rel: R,
    size: u64,
    mtime_ns: u64,
    has_digest: bool,
    digest: [u8; 32],
    read_at_ms: u64,
    record_offset: u64,
    record_len: u32,
}

fn write_toc_entry(entry: &TocEntry<&str>, out: &mut Vec<u8>) {
    write_str(entry.rel, out);
    out.extend_from_slice(&entry.size.to_le_bytes());
    out.extend_from_slice(&entry.mtime_ns.to_le_bytes());
    out.push(u8::from(entry.has_digest));
    out.extend_from_slice(&entry.digest);
    out.extend_from_slice(&entry.read_at_ms.to_le_bytes());
    out.extend_from_slice(&entry.record_offset.to_le_bytes());
    out.extend_from_slice(&entry.record_len.to_le_bytes());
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
    let words_at = writer.section(|out| {
        buf.clear();
        write_varint(live_ids.len() as u64, &mut buf);
        out.write_all(&buf)?;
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
            out.write_all(&buf)?;
        }
        Ok(())
    })?;
    drop(live_ids);

    let mut node_to_toc: Vec<u32> = vec![u32::MAX; graph.nodes.len()];
    let mut persisted_count = 0u32;
    for (node_idx, node) in graph.nodes.iter().enumerate() {
        if node.fingerprint.is_some() {
            node_to_toc[node_idx] = persisted_count;
            persisted_count += 1;
        }
    }

    let mut toc: Vec<TocEntry<&str>> = Vec::with_capacity(persisted_count as usize);
    let mut remapped_tokens: Vec<(u32, u32)> = Vec::new();
    let mut token_ids_buf: Vec<u32> = Vec::new();
    let mut token_cnt_buf: Vec<u32> = Vec::new();
    let mut call_scratch: Vec<CompactCall> = Vec::new();
    let mut edge_indices: Vec<u32> = Vec::new();
    let records_at = writer.section(|out| {
        let mut record_offset = 0u64;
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

            let record_len = u32::try_from(buf.len()).map_err(|_| io::Error::other("record exceeds u32"))?;
            out.write_all(&buf)?;
            toc.push(TocEntry {
                rel: node.rel.as_str(),
                size,
                mtime_ns,
                has_digest: true,
                digest: node.digest,
                read_at_ms: node.read_at_ms,
                record_offset,
                record_len,
            });
            record_offset += u64::from(record_len);
        }
        Ok(())
    })?;
    drop(remap);
    drop(node_to_toc);

    let toc_at = writer.section(|out| {
        buf.clear();
        write_varint(toc.len() as u64, &mut buf);
        for entry in &toc {
            write_toc_entry(entry, &mut buf);
        }
        out.write_all(&buf)
    })?;
    let links_at = writer.section(|out| {
        buf.clear();
        write_inputs(graph.observed_inputs(), &mut buf);
        out.write_all(&buf)
    })?;

    writer.finish([words_at, records_at, toc_at, links_at])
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
    let words_at = writer.section(|out| {
        buf.clear();
        write_str_list(&word_list, &mut buf);
        out.write_all(&buf)
    })?;

    let mut toc: Vec<TocEntry<&str>> = Vec::with_capacity(files.len());
    let mut tok_ids: Vec<u32> = Vec::new();
    let records_at = writer.section(|out| {
        let mut record_offset = 0u64;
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

            let record_len = u32::try_from(buf.len()).map_err(|_| io::Error::other("record exceeds u32"))?;
            out.write_all(&buf)?;
            let (has_digest, digest) = match super::graph::digest_from_hex(&file.digest) {
                Some(d) => (true, d),
                None => (false, [0u8; 32]),
            };
            toc.push(TocEntry {
                rel: file.rel.as_str(),
                size: file.size,
                mtime_ns: file.mtime_ns,
                has_digest,
                digest,
                read_at_ms: file.read_at_ms,
                record_offset,
                record_len,
            });
            record_offset += u64::from(record_len);
        }
        Ok(())
    })?;

    let toc_at = writer.section(|out| {
        buf.clear();
        write_varint(toc.len() as u64, &mut buf);
        for entry in &toc {
            write_toc_entry(entry, &mut buf);
        }
        out.write_all(&buf)
    })?;
    let links_at = writer.section(|out| {
        buf.clear();
        write_inputs(&[], &mut buf);
        out.write_all(&buf)
    })?;

    writer.finish([words_at, records_at, toc_at, links_at])
}

/// Encodes one append-only delta frame for `.cglog` containing only the changed/removed files, continuing the snapshot `id`.
/// Returns `Ok(None)` when the frame would exceed `max_frame_bytes`, letting the caller fall back to streaming a fresh
/// compacted `.cgidx` snapshot without buffering unbounded frames.
pub(super) fn encode_delta_frame(
    graph: &Graph,
    delta: &PersistDelta,
    id: &SnapshotId,
    key: &str,
    epoch: &str,
    receipts: &Receipts,
    max_frame_bytes: u64,
) -> io::Result<Option<Vec<u8>>> {
    /// Beyond any ratio records compress at (a little over 2): past it the frame cannot fit.
    const MAX_RATIO: u64 = 4;
    let Some(max_payload_bytes) = max_frame_bytes.checked_sub(FRAME_OVERHEAD_BYTES) else {
        return Ok(None);
    };
    let over = |plain: &Vec<u8>| plain.len() as u64 > max_payload_bytes.saturating_mul(MAX_RATIO);
    let mut plain = Vec::new();
    plain.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
    plain.extend_from_slice(id);
    write_str(key, &mut plain);
    write_str(epoch, &mut plain);
    write_receipts(receipts, &mut plain);
    write_str_list(&delta.removed_rels, &mut plain);
    let write_edges = |node_idx: usize, plain: &mut Vec<u8>| {
        let imports = graph.import_rels_of(node_idx);
        write_varint(imports.len() as u64, plain);
        for rel in imports {
            write_str(rel, plain);
        }
    };

    let upserted: HashSet<&str> = delta.upserted_rels.iter().map(String::as_str).collect();
    let upserted_nodes: Vec<(usize, &Node, (u64, u64))> = upserted
        .iter()
        .filter_map(|rel| {
            let node_idx = graph.node_index(rel)?;
            let node = &graph.nodes[node_idx];
            Some((node_idx, node, node.fingerprint?))
        })
        .collect();
    write_varint(upserted_nodes.len() as u64, &mut plain);
    for (node_idx, node, (size, mtime_ns)) in upserted_nodes {
        write_str(&node.rel, &mut plain);
        plain.extend_from_slice(&size.to_le_bytes());
        plain.extend_from_slice(&mtime_ns.to_le_bytes());
        plain.push(1); // has_digest
        plain.extend_from_slice(&node.digest);
        plain.extend_from_slice(&node.read_at_ms.to_le_bytes());
        encode_record_head(node, &mut plain);
        graph.with_words(|words| {
            write_varint(node.tokens.len() as u64, &mut plain);
            for &id in node.tokens.iter() {
                write_str(words.word(id), &mut plain);
            }
            node.token_counts.encode(&mut plain);
            match &node.calls {
                Some(calls) => {
                    plain.push(1);
                    calls.encode_delta(|id| words.word(id), &mut plain);
                }
                None => plain.push(0),
            }
        });
        write_edges(node_idx, &mut plain);
        if over(&plain) {
            return Ok(None);
        }
    }
    match &delta.relinked_rels {
        Some(rels) => {
            plain.push(1);
            let relinked: Vec<(usize, &str)> =
                rels.iter().filter(|rel| !upserted.contains(rel.as_str())).filter_map(|rel| Some((graph.node_index(rel)?, rel.as_str()))).collect();
            write_varint(relinked.len() as u64, &mut plain);
            for (node_idx, rel) in relinked {
                write_str(rel, &mut plain);
                write_edges(node_idx, &mut plain);
            }
            write_inputs(graph.observed_inputs(), &mut plain);
        }
        None => plain.push(0),
    }
    if over(&plain) {
        return Ok(None);
    }

    let payload = zstd::bulk::compress(&plain, ZSTD_LEVEL)?;
    if payload.len() as u64 > max_payload_bytes {
        return Ok(None);
    }
    let frame_len = u32::try_from(payload.len()).map_err(|_| io::Error::other("delta frame exceeds u32"))?;
    let mut frame = Vec::with_capacity(payload.len() + FRAME_OVERHEAD_BYTES as usize);
    frame.extend_from_slice(FRAME_MAGIC);
    frame.extend_from_slice(&frame_len.to_le_bytes());
    frame.extend_from_slice(&payload);
    frame.extend_from_slice(&Sha256::digest(&payload)[..4]);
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
    /// The live files of the snapshot + delta log, `toc_rels` first.
    pub live_rels: Vec<String>,
    /// The records the caller's filter accepted.
    pub records: HashMap<String, DecodedRecord>,
    pub receipts: Receipts,
    pub foreign: bool,
    /// Persisted resolver observations when all persisted `resolved_imports` are coherent.
    pub persisted_inputs: Option<Vec<ObservedInput>>,
    /// The state of the disk copy it is; `None` for a version no frame is appended to.
    pub at: Option<StoredAt>,
}

#[derive(Default)]
struct DeltaOverlay {
    epoch: String,
    receipts: Receipts,
    removed: HashSet<String>,
    upserted: HashMap<String, DecodedRecord>,
    /// The edges of base files whose links alone were made again.
    relinked: HashMap<String, Vec<String>>,
    /// The resolver inputs, when the links were made again.
    inputs: Option<Vec<ObservedInput>>,
}

impl DeltaOverlay {
    /// Takes in one frame's payload from `cur`, its content; `None`: it does not decode.
    fn apply(&mut self, payload: &[u8], mut cur: usize, packed: bool) -> Option<()> {
        self.epoch = read_str(payload, &mut cur)?.to_owned();
        self.receipts = read_receipts(payload, &mut cur)?;
        if !packed {
            // Whether the links stayed as they were.
            cur += 1;
        }
        for rel in read_str_list(payload, &mut cur)? {
            self.upserted.remove(&rel);
            self.relinked.remove(&rel);
            self.removed.insert(rel);
        }
        for _ in 0..read_varint(payload, &mut cur)? {
            let rel = read_str(payload, &mut cur)?.to_owned();
            let size = read_u64(payload, &mut cur)?;
            let mtime_ns = read_u64(payload, &mut cur)?;
            let has_digest = *payload.get(cur)? != 0;
            cur += 1;
            let digest: [u8; 32] = payload.get(cur..cur + 32)?.try_into().ok()?;
            cur += 32;
            let read_at_ms = read_u64(payload, &mut cur)?;
            let RecordHead { parse_error, package_name, namespace_name, go_package_name, calls_bytes, has_reexports, raw_imports, top_level_types, symbols } =
                decode_record_head(payload, &mut cur)?;
            let tokens = read_str_list(payload, &mut cur)?;
            let token_counts = TokenCounts::decode(payload, &mut cur, tokens.len())?;
            let has_calls = *payload.get(cur)?;
            cur += 1;
            let calls = if has_calls != 0 { DecodedCalls::Delta(CompactCalls::decode_delta(payload, &mut cur)?) } else { DecodedCalls::None };
            let resolved_imports = DecodedEdges::Delta(read_str_list(payload, &mut cur)?);
            self.removed.remove(&rel);
            self.relinked.remove(&rel);
            self.upserted.insert(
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
                    resolved_imports,
                },
            );
        }
        if packed {
            let linked = *payload.get(cur)? != 0;
            cur += 1;
            if linked {
                for _ in 0..read_varint(payload, &mut cur)? {
                    let rel = read_str(payload, &mut cur)?.to_owned();
                    let edges = read_str_list(payload, &mut cur)?;
                    match self.upserted.get_mut(&rel) {
                        Some(record) => record.resolved_imports = DecodedEdges::Delta(edges),
                        None => {
                            self.relinked.insert(rel, edges);
                        }
                    }
                }
                self.inputs = Some(read_inputs(payload, &mut cur)?);
            }
        }
        Some(())
    }
}

/// The next whole frame of a log at `pos`: its payload's length. `None` at the end, and where a write was cut short.
fn frame_at(log: &mut File, pos: u64, log_len: u64) -> Option<u32> {
    if pos + FRAME_OVERHEAD_BYTES > log_len {
        return None;
    }
    let mut head = [0u8; 8];
    log.seek(SeekFrom::Start(pos)).ok()?;
    log.read_exact(&mut head).ok()?;
    let len = u32::from_le_bytes(head[4..].try_into().expect("4 bytes"));
    if &head[..4] != FRAME_MAGIC || pos + u64::from(len) + FRAME_OVERHEAD_BYTES > log_len {
        return None;
    }
    let mut end = [0u8; 4];
    log.seek(SeekFrom::Start(pos + u64::from(len) + FRAME_OVERHEAD_BYTES - 4)).ok()?;
    log.read_exact(&mut end).ok()?;
    (&end == FRAME_END).then_some(len)
}

/// The frames of the log that continue the snapshot `id` names (`None`: one of `PLAIN_VERSION`, which has no id), the log's
/// length to the end of the last of them and that one's checksum. The first that is damaged or another snapshot's ends them.
/// `None`: a frame is what was written and does not decode, so its state is unknown.
fn read_delta_log(log_path: &Path, expected_key: &str, id: Option<&SnapshotId>) -> Option<(Option<DeltaOverlay>, u64, [u8; 4])> {
    let mut overlay: Option<DeltaOverlay> = None;
    let (mut pos, mut last_sum) = (0u64, [0u8; 4]);
    let Ok(mut log) = File::open(log_path) else { return Some((None, pos, last_sum)) };
    let log_len = log.metadata().ok()?.len();
    let mut payload = Vec::new();
    while let Some(len) = frame_at(&mut log, pos, log_len) {
        let mut sum = [0u8; 4];
        payload.resize(len as usize, 0);
        log.seek(SeekFrom::Start(pos + 8)).ok()?;
        if log.read_exact(&mut payload).is_err() || log.read_exact(&mut sum).is_err() || Sha256::digest(&payload)[..4] != sum {
            break;
        }
        let plain = if id.is_some() { zstd::decode_all(payload.as_slice()).ok()? } else { std::mem::take(&mut payload) };
        let Some(body) = frame_body(&plain, expected_key, id) else { break };
        overlay.get_or_insert_default().apply(&plain, body, id.is_some())?;
        pos += u64::from(len) + FRAME_OVERHEAD_BYTES;
        last_sum = sum;
    }
    Some((overlay, pos, last_sum))
}

/// Where the content of a frame of the snapshot `id` of `expected_key` begins in its payload; `None`: it is another's.
fn frame_body(payload: &[u8], expected_key: &str, id: Option<&SnapshotId>) -> Option<usize> {
    let version = if id.is_some() { FORMAT_VERSION } else { PLAIN_VERSION };
    if payload.get(..4)? != version.to_le_bytes() {
        return None;
    }
    let mut cur = 4usize;
    if let Some(id) = id {
        if payload.get(4..20)? != id {
            return None;
        }
        cur = 20;
    }
    (read_str(payload, &mut cur)? == expected_key).then_some(cur)
}

pub(super) type FileFilter<'a> = &'a dyn Fn(&str, u64, u64, bool) -> bool;

/// One section's content, decompressed when the snapshot's version packs its sections.
fn section<'f>(mut file: &'f File, (offset, len): (u64, u64), packed: bool) -> Option<Box<dyn Read + 'f>> {
    file.seek(SeekFrom::Start(offset)).ok()?;
    let raw = file.take(len);
    Some(if packed { Box::new(zstd::Decoder::new(raw).ok()?) } else { Box::new(BufReader::new(raw)) })
}

fn whole_section(file: &File, place: (u64, u64), packed: bool) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    section(file, place, packed)?.read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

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
    let mut head = [0u8; 12];
    file.read_exact(&mut head).ok()?;
    if &head[..8] != MAGIC_IDX {
        return None;
    }
    let packed = match u32::from_le_bytes(head[8..].try_into().expect("4 bytes")) {
        FORMAT_VERSION => true,
        PLAIN_VERSION => false,
        _ => return None,
    };
    let footer_len = if packed { FOOTER_BYTES } else { PLAIN_FOOTER_BYTES };
    let footer_at = file_len.checked_sub(footer_len)?;
    file.seek(SeekFrom::Start(footer_at)).ok()?;
    let mut footer = vec![0u8; footer_len as usize];
    file.read_exact(&mut footer).ok()?;
    if !footer.ends_with(MAGIC_END) {
        return None;
    }
    // Before anything is decompressed: what damaged bytes decompress to has no bound.
    if packed {
        let mut sum = Sha256::new();
        file.seek(SeekFrom::Start(0)).ok()?;
        io::copy(&mut BufReader::with_capacity(256 * 1024, (&file).take(footer_at + PLACES_BYTES)), &mut sum).ok()?;
        if sum.finalize()[..] != footer[PLACES_BYTES as usize..][..32] {
            return None;
        }
    }
    let place = |at: usize| {
        let u64_at = |at: usize| u64::from_le_bytes(footer[at..at + 8].try_into().expect("8 bytes"));
        let (offset, len) = (u64_at(at), u64_at(at + 8));
        (offset.checked_add(len)? <= footer_at).then_some((offset, len))
    };
    let (words_at, records_at, toc_at, links_at) = (place(0)?, place(16)?, place(32)?, place(48)?);

    let header = whole_section(&file, (0, words_at.0), false)?;
    let mut cur = 12usize;
    let id: Option<SnapshotId> = if packed { Some(header.get(12..28)?.try_into().ok()?) } else { None };
    if packed {
        cur = 28;
    }
    if read_str(&header, &mut cur)? != expected_key {
        return None;
    }
    let epoch = read_str(&header, &mut cur)?.to_owned();
    let receipts = read_receipts(&header, &mut cur)?;
    drop(header);

    // Where the records' offsets count from, and how far they reach when the section says so.
    let (records_start, records_end) = if packed { (0, u64::MAX) } else { (records_at.0, records_at.0 + records_at.1) };
    let toc_bytes = whole_section(&file, toc_at, packed)?;
    let mut cur = 0usize;
    let toc_count = usize::try_from(read_varint(&toc_bytes, &mut cur)?).ok()?;
    // Each TOC entry takes at least 70 bytes (1-byte rel len + 8+8+1+32+8+8+4 fixed fields).
    if toc_count > toc_bytes.len().saturating_sub(cur) / 70 {
        return None;
    }
    let mut toc: Vec<TocEntry<String>> = Vec::with_capacity(toc_count);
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
        if record_offset.checked_add(u64::from(record_len))? > records_end {
            return None;
        }
        let record_offset = record_offset.checked_sub(records_start)?;
        toc.push(TocEntry { rel, size, mtime_ns, has_digest, digest, read_at_ms, record_offset, record_len });
    }
    drop(toc_bytes);

    let (overlay, log_len, last_sum) = read_delta_log(log_path, expected_key, id.as_ref())?;
    let at = id.map(|id| StoredAt { id, log_len, last_sum });
    let logged = overlay.is_some();
    let overlay = overlay.unwrap_or(DeltaOverlay { epoch, receipts, ..DeltaOverlay::default() });
    let DeltaOverlay { epoch, mut receipts, removed, upserted, mut relinked, inputs } = overlay;
    let foreign = epoch != ledger_epoch;
    if foreign {
        receipts.clear();
    }

    let word_bytes = whole_section(&file, words_at, packed)?;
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

    let mut live_rels: Vec<String> = Vec::with_capacity(toc.len() + upserted.len());
    let mut records: HashMap<String, DecodedRecord> = HashMap::new();
    let mut reader = section(&file, records_at, packed)?;
    let mut read_to = 0u64;
    let mut rec_buf: Vec<u8> = Vec::new();
    for entry in &toc {
        if removed.contains(&entry.rel) || upserted.contains_key(&entry.rel) {
            continue;
        }
        live_rels.push(entry.rel.clone());
        if let Some(filter) = want_file
            && !filter(&entry.rel, entry.size, entry.mtime_ns, entry.has_digest)
        {
            continue;
        }
        // The records lie in the TOC's order: what is not wanted is read past.
        let gap = entry.record_offset.checked_sub(read_to)?;
        if gap > 0 && io::copy(&mut reader.by_ref().take(gap), &mut io::sink()).ok()? != gap {
            return None;
        }
        rec_buf.clear();
        if reader.by_ref().take(u64::from(entry.record_len)).read_to_end(&mut rec_buf).ok()? != entry.record_len as usize {
            return None;
        }
        read_to = entry.record_offset + u64::from(entry.record_len);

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
                resolved_imports: match relinked.remove(&entry.rel) {
                    Some(edges) => DecodedEdges::Delta(edges),
                    None => DecodedEdges::Base(edge_ids.into_boxed_slice()),
                },
            },
        );
    }
    drop(reader);

    // Apply overlaid delta records
    for (rel, rec) in upserted {
        live_rels.push(rel.clone());
        if want_file.is_none_or(|filter| filter(&rel, rec.size, rec.mtime_ns, rec.has_digest)) {
            records.insert(rel, rec);
        }
    }

    let toc_rels: Vec<String> = toc.into_iter().map(|entry| entry.rel).collect();
    let persisted_inputs = inputs.or_else(|| {
        let links = whole_section(&file, links_at, packed)?;
        let mut cur = 0usize;
        if !packed {
            // A plain log does not say which snapshot it continues: its edges are not taken for this one's.
            if logged || links.first() != Some(&1) {
                return None;
            }
            cur = 1;
        }
        read_inputs(&links, &mut cur)
    });

    Some(StreamedSnapshot { base_words, toc_rels, live_rels, records, receipts, foreign, persisted_inputs, at })
}

/// Test helper: the sections of the snapshot `bytes`, each as it lies there, after the header's end.
#[cfg(test)]
fn raw_sections(bytes: &[u8]) -> (usize, [&[u8]; 4]) {
    let pairs = &bytes[bytes.len() - FOOTER_BYTES as usize..];
    let at = |at: usize| u64::from_le_bytes(pairs[at..at + 8].try_into().unwrap()) as usize;
    (at(0), [0, 16, 32, 48].map(|pair| &bytes[at(pair)..at(pair) + at(pair + 8)]))
}

/// Test helper: replaces one exact symbol name in `<hash>.cgidx` records (same UTF-8 byte length)
/// so a test can verify an unchanged file is served from the disk cache rather than re-parsed.
#[cfg(test)]
pub(super) fn patch_symbol_text_in_idx(idx_path: &Path, from: &str, to: &str) {
    assert_eq!(from.len(), to.len(), "in-place patch requires equal byte length");
    let bytes = std::fs::read(idx_path).unwrap();
    let (header, mut sections) = raw_sections(&bytes);
    let mut records = zstd::decode_all(sections[1]).unwrap();
    let needle = from.as_bytes();
    let found = records.windows(needle.len()).position(|window| window == needle);
    let found = found.unwrap_or_else(|| panic!("symbol text `{from}` not found in records section"));
    records[found..found + needle.len()].copy_from_slice(to.as_bytes());
    let records = zstd::encode_all(records.as_slice(), ZSTD_LEVEL).unwrap();
    sections[1] = &records;
    let mut out = Vec::new();
    let mut writer = CountingWrite::new(&mut out);
    writer.write_all(&bytes[..header]).unwrap();
    let places = sections.map(|section| {
        writer.write_all(section).unwrap();
        (writer.pos - section.len() as u64, section.len() as u64)
    });
    writer.finish(places).unwrap();
    std::fs::write(idx_path, out).unwrap();
}

/// Test helper: writes the snapshot at `idx_path` to `plain_path` as `PLAIN_VERSION` had it.
#[cfg(test)]
pub(super) fn write_as_plain(idx_path: &Path, plain_path: &Path) {
    let bytes = std::fs::read(idx_path).unwrap();
    let (header, sections) = raw_sections(&bytes);
    let [words, records, toc, links] = sections.map(|section| zstd::decode_all(section).unwrap());
    let mut out = MAGIC_IDX.to_vec();
    out.extend_from_slice(&PLAIN_VERSION.to_le_bytes());
    out.extend_from_slice(&bytes[28..header]);
    let mut place = |section: &[u8]| {
        out.extend_from_slice(section);
        ((out.len() - section.len()) as u64, section.len() as u64)
    };
    let words = place(&words);
    let records = place(&records);
    let mut plain_toc = Vec::new();
    let mut cur = 0;
    let count = read_varint(&toc, &mut cur).unwrap();
    write_varint(count, &mut plain_toc);
    for _ in 0..count {
        let from = cur;
        read_str(&toc, &mut cur).unwrap();
        cur += 57;
        plain_toc.extend_from_slice(&toc[from..cur]);
        plain_toc.extend_from_slice(&(read_u64(&toc, &mut cur).unwrap() + records.0).to_le_bytes());
        plain_toc.extend_from_slice(&toc[cur..cur + 4]);
        cur += 4;
    }
    let toc = place(&plain_toc);
    let links = place(&[&[1], links.as_slice()].concat());
    encode_places([words, records, toc, links], &mut out);
    out.extend_from_slice(MAGIC_END);
    std::fs::write(plain_path, out).unwrap();
}
