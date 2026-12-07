//! Physical-line `serde_json` byte-offset indexer for `changes/<hash>.jsonl` and legacy
//! `changes/<hash>.json`.
//!
//! Framing and acceptance match full parsing: physical lines are split strictly on `\n` into one
//! reusable transient line buffer, and each line is decoded with `serde_json::from_slice` using
//! borrowed `&RawValue` slices for exact record byte spans and `serde_json::Value` for per-record
//! validation (rejecting out-of-range numbers like `1e400` per base record and per delta line).
//! The long-lived [`ChangeIndex`] retains only compact per-record metadata; resident memory is
//! bounded by the index cache rather than by transient scan buffers.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "blocking file I/O inside ReviewDisk lane jobs")]

use std::collections::HashMap;
use std::io;
use std::io::BufRead;
use std::io::BufReader;
use std::io::Seek;
use std::io::SeekFrom;

use indexmap::IndexMap;
use indexmap::IndexSet;
use serde_json::Value;
use serde_json::value::RawValue;

use super::super::patch::clean;
use super::super::patch::obj_f64;
use super::super::patch::obj_str;
use super::super::recovery::TurnRecoveryRecord;
use super::super::review_diff::Obj;
use super::CHANGES_VERSION;
use mixdog_core_api::turn_review::RecoveryPathState;

const READER_BUF_BYTES: usize = 64 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::turn_review) enum RecordKind {
    Git,
    Tracked,
    Other,
}

pub(super) fn record_kind_of(s: &str) -> RecordKind {
    match s {
        "git" => RecordKind::Git,
        "tracked" => RecordKind::Tracked,
        _ => RecordKind::Other,
    }
}

pub(super) fn recovery_has_stored_blobs(tr: &TurnRecoveryRecord) -> bool {
    tr.paths.iter().any(|p| {
        matches!(&p.start, RecoveryPathState::Present { sha256, blob_stored: true, .. } if !sha256.is_empty())
            || p.reapply_blob.as_ref().is_some_and(|rb| !rb.sha256.is_empty())
    })
}

pub(super) fn recovery_span_in_slice(slice: &[u8]) -> (usize, usize) {
    let Ok(map) = serde_json::from_slice::<HashMap<String, &RawValue>>(slice) else {
        return (0, 0);
    };
    let Some(raw) = map.get("recovery") else {
        return (0, 0);
    };
    let s = raw.get();
    (s.as_ptr() as usize - slice.as_ptr() as usize, s.len())
}

/// Lightweight metadata view exposed to filtered streaming callers (e.g. session review).
#[derive(Clone, Copy, Debug)]
pub(in crate::turn_review) struct RecordIndexMeta {
    pub kind: RecordKind,
    pub has_files: bool,
    pub has_outside: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct RecordMeta {
    /// Byte offset of the record's opening `{` in the file.
    pub(super) offset: u64,
    /// Exact UTF-8 byte length of the record's `{...}` JSON object in the file (raw JSON bytes).
    pub(super) bytes: usize,
    /// `createdAt` normalized (`NaN` -> `0.0`).
    pub(super) created_at: f64,
    /// Record `kind` (`"git"`, `"tracked"`, or other).
    pub(super) kind: RecordKind,
    /// True iff `record["files"]` is a non-empty JSON array.
    pub(super) has_files: bool,
    /// True iff `record["outside"]` is a non-empty JSON array.
    pub(super) has_outside: bool,
    /// Matches `has_undo_record(&record)`.
    pub(super) has_undo: bool,
    /// Matches `is_no_edit_record(&record, session_id)`.
    pub(super) is_no_edit: bool,
    /// True when `record["recovery"]` holds stored recovery blobs.
    pub(super) has_recovery_blobs: bool,
    /// Record-relative byte offset and length of `record["recovery"]` (`recovery_len == 0` if none).
    pub(super) recovery_rel: usize,
    pub(super) recovery_len: usize,
}

impl RecordMeta {
    pub(super) fn index_meta(&self) -> RecordIndexMeta {
        RecordIndexMeta { kind: self.kind, has_files: self.has_files, has_outside: self.has_outside }
    }
}

/// Compact byte-offset index of one session's changes file. Resident memory is proportional only
/// to the number of live records and evicted no-edit ids, never to record payloads.
#[derive(Default)]
pub(super) struct ChangeIndex {
    /// Live checkpoints in file order (identical `IndexMap` order to full parsing).
    pub(super) records: IndexMap<String, RecordMeta>,
    /// Checkpoint ids previously recorded with no file edits and evicted under the byte budget.
    pub(super) evicted_no_edits: IndexSet<String>,
    /// Summed raw JSON bytes of live `records`.
    pub(super) live: usize,
    /// Superseded/evicted raw JSON bytes still in the file.
    pub(super) dead: usize,
    /// Whether this came from the appendable `.jsonl` file (false for legacy `.json`).
    pub(super) stored: bool,
    /// Whether the base line was damaged and records were salvaged from later delta lines.
    pub(super) damaged_base: bool,
    /// File length in bytes this index describes.
    pub(super) file_size: u64,
    /// Lazily computed unique stored recovery blob bytes for this immutable generation.
    pub(super) cached_recovery_bytes: std::sync::OnceLock<u64>,
}

impl ChangeIndex {
    pub(super) fn resident_bytes(&self) -> usize {
        let base = std::mem::size_of::<Self>();
        let rec_slots = self.records.capacity() * (std::mem::size_of::<String>() + std::mem::size_of::<RecordMeta>() + 24);
        let rec_keys: usize = self.records.keys().map(String::capacity).sum();
        let ev_slots = self.evicted_no_edits.capacity() * (std::mem::size_of::<String>() + 24);
        let ev_keys: usize = self.evicted_no_edits.iter().map(String::capacity).sum();
        base + rec_slots + rec_keys + ev_slots + ev_keys
    }
}

/// Why an existing changes file could not be interpreted as a readable v1 history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum UninterpretableReason {
    /// Base line declared a format version other than `CHANGES_VERSION` (e.g. after a downgrade).
    UnsupportedVersion(u64),
    /// Base line declared a different `sessionId` than expected.
    SessionMismatch,
    /// Base line was malformed and no valid later delta lines could be recovered.
    Damaged,
}

/// Classification of a scanned changes file.
pub(super) enum ScanState {
    Valid(ChangeIndex),
    Uninterpretable(UninterpretableReason),
}

/// Result of a complete coherent-checkable scan: the parsed state plus the exact number of bytes
/// read from the file handle.
pub(super) struct ScanOutcome {
    pub(super) state: ScanState,
    pub(super) bytes_read: u64,
    #[cfg(test)]
    pub(super) peak_line_buf_bytes: usize,
    #[cfg(test)]
    pub(super) max_record_bytes: usize,
}

/// Result of a single-pass full parse fallback when an unlocked external mutator races even under
/// the session lock, so callers still receive every intact checkpoint without seeking back.
pub(super) struct FullParseResult {
    pub(super) records: IndexMap<String, (Obj, RecordMeta)>,
    pub(super) evicted_no_edits: IndexSet<String>,
}

fn meta_from_record_obj(record: &Obj, slice: &[u8], session_id: &str, offset: u64, bytes: usize) -> Option<(String, RecordMeta)> {
    let id = record.get("checkpointId")?.as_str()?.to_owned();
    let created_at = {
        let n = obj_f64(record, "createdAt");
        if n.is_nan() { 0.0 } else { n }
    };
    let kind = record_kind_of(obj_str(record, "kind"));
    let files_arr = record.get("files").and_then(Value::as_array);
    let has_files = files_arr.is_some_and(|a| !a.is_empty());
    let has_files_undo = files_arr.is_some_and(|files| {
        files
            .iter()
            .filter_map(Value::as_object)
            .any(|f| f.get("revertable") != Some(&Value::Bool(false)) && f.get("patch").and_then(Value::as_str).is_some_and(|p| !p.is_empty()))
    });
    let has_outside = record.get("outside").and_then(Value::as_array).is_some_and(|a| !a.is_empty());
    let parsed_recovery = crate::turn_review::recovery::record_turn_recovery(record);
    let has_recovery_undo =
        parsed_recovery.as_ref().is_some_and(|tr| tr.capture_error.is_none() && tr.paths.iter().any(|p| p.state == "applied" && p.is_revertable()));
    let has_recovery_blobs = parsed_recovery.as_ref().is_some_and(recovery_has_stored_blobs);
    let (recovery_rel, recovery_len) = if has_recovery_blobs { recovery_span_in_slice(slice) } else { (0, 0) };
    let owner_ok = ["ownerSessionId", "sessionId"].iter().all(|key| {
        let owner = clean(obj_str(record, key));
        owner.is_empty() || owner == session_id
    });
    let array_empty_or_absent = |key: &str| match record.get(key) {
        None | Some(Value::Null) => true,
        Some(Value::Array(a)) => a.is_empty(),
        Some(_) => false,
    };
    let recovery_no_edit = match record.get("recovery") {
        None | Some(Value::Null) => true,
        Some(_) => parsed_recovery.is_some_and(|tr| tr.paths.is_empty() && tr.capture_error.is_none()),
    };
    let is_no_edit = owner_ok && array_empty_or_absent("files") && array_empty_or_absent("worktree") && array_empty_or_absent("outside") && recovery_no_edit;
    Some((
        id,
        RecordMeta {
            offset,
            bytes,
            created_at,
            kind,
            has_files,
            has_outside,
            has_undo: has_files_undo || has_recovery_undo,
            is_no_edit,
            has_recovery_blobs,
            recovery_rel,
            recovery_len,
        },
    ))
}

fn decode_record_slice(slice: &[u8], offset: u64, session_id: &str) -> Option<(String, Obj, RecordMeta)> {
    let Value::Object(record) = serde_json::from_slice::<Value>(slice).ok()? else { return None };
    let (id, meta) = meta_from_record_obj(&record, slice, session_id, offset, slice.len())?;
    Some((id, record, meta))
}

fn validate_record_slice(slice: &[u8], offset: u64, session_id: &str) -> Option<(String, RecordMeta)> {
    let (id, _, meta) = decode_record_slice(slice, offset, session_id)?;
    Some((id, meta))
}

enum BaseLineParsed {
    Valid(ChangeIndex),
    UnsupportedVersion(u64),
    SessionMismatch,
    Damaged,
}

fn parse_base_line_slice(line: &[u8], line_start: u64, session_id: &str, stored: bool, max_record_bytes: &mut usize) -> BaseLineParsed {
    let Ok(base) = serde_json::from_slice::<HashMap<String, &RawValue>>(line) else {
        return BaseLineParsed::Damaged;
    };
    // A base that names another session is that session's file, whatever else is wrong with it.
    let named_session = base.get("sessionId").and_then(|v| serde_json::from_str::<String>(v.get()).ok());
    if named_session.as_deref().is_some_and(|named| named != session_id) {
        return BaseLineParsed::SessionMismatch;
    }
    match base.get("version").and_then(|v| v.get().trim().parse::<u64>().ok()) {
        Some(v) if v != CHANGES_VERSION => return BaseLineParsed::UnsupportedVersion(v),
        None => return BaseLineParsed::Damaged,
        Some(_) => {}
    }
    if named_session.is_none() {
        return BaseLineParsed::Damaged;
    }
    let Some(raws) = base.get("records").and_then(|v| serde_json::from_str::<Vec<&RawValue>>(v.get()).ok()) else {
        return BaseLineParsed::Damaged;
    };
    let line_ptr = line.as_ptr() as usize;
    let mut records: IndexMap<String, RecordMeta> = IndexMap::new();
    for raw in raws {
        let raw_str = raw.get();
        let rel = raw_str.as_ptr() as usize - line_ptr;
        *max_record_bytes = (*max_record_bytes).max(raw_str.len());
        if let Some((id, meta)) = validate_record_slice(raw_str.as_bytes(), line_start + rel as u64, session_id) {
            records.insert(id, meta);
        }
    }
    let mut evicted_no_edits = IndexSet::new();
    if let Some(evicted) = base.get("evictedNoEdits").and_then(|v| serde_json::from_str::<Vec<Value>>(v.get()).ok()) {
        for gone in evicted.iter().filter_map(Value::as_str) {
            if !gone.is_empty() && !records.contains_key(gone) {
                evicted_no_edits.insert(gone.to_owned());
            }
        }
    }
    let live = records.values().map(|e| e.bytes).fold(0usize, usize::saturating_add);
    BaseLineParsed::Valid(ChangeIndex {
        records,
        evicted_no_edits,
        live,
        dead: 0,
        stored,
        damaged_base: false,
        file_size: 0,
        cached_recovery_bytes: std::sync::OnceLock::new(),
    })
}

fn parse_delta_line_slice(line: &[u8], line_start: u64, session_id: &str, index: &mut ChangeIndex, max_record_bytes: &mut usize) {
    if line.is_empty() {
        return;
    }
    let Ok(item) = serde_json::from_slice::<HashMap<String, &RawValue>>(line) else { return };
    let Some(put_raw) = item.get("put") else { return };
    let Some(evict_vals) = item.get("evict").and_then(|v| serde_json::from_str::<Vec<Value>>(v.get()).ok()) else { return };
    let put_str = put_raw.get();
    let rel = put_str.as_ptr() as usize - line.as_ptr() as usize;
    *max_record_bytes = (*max_record_bytes).max(put_str.len());
    let Some((id, meta)) = validate_record_slice(put_str.as_bytes(), line_start + rel as u64, session_id) else { return };
    for gone in evict_vals.iter().filter_map(Value::as_str) {
        if let Some(old) = index.records.shift_remove(gone) {
            index.live = index.live.saturating_sub(old.bytes);
            index.dead = index.dead.saturating_add(old.bytes);
            if old.is_no_edit {
                index.evicted_no_edits.insert(gone.to_owned());
            }
        }
    }
    if let Some(vals) = item.get("evictNoEdits").and_then(|v| serde_json::from_str::<Vec<Value>>(v.get()).ok()) {
        for gone in vals.iter().filter_map(Value::as_str) {
            if !gone.is_empty() && !index.records.contains_key(gone) {
                index.evicted_no_edits.insert(gone.to_owned());
            }
        }
    }
    if let Some(old) = index.records.get(&id) {
        index.live = index.live.saturating_sub(old.bytes);
        index.dead = index.dead.saturating_add(old.bytes);
    }
    index.live = index.live.saturating_add(meta.bytes);
    index.evicted_no_edits.shift_remove(&id);
    index.records.insert(id, meta);
}

fn read_physical_line(reader: &mut BufReader<&mut std::fs::File>, line_buf: &mut Vec<u8>) -> io::Result<Option<(usize, bool)>> {
    line_buf.clear();
    let n = reader.read_until(b'\n', line_buf)?;
    if n == 0 {
        return Ok(None);
    }
    let had_nl = line_buf.last() == Some(&b'\n');
    Ok(Some((n, had_nl)))
}

/// Builds a `ChangeIndex` from `file` (from byte 0 to EOF) by splitting physical lines into one
/// reusable buffer and decoding each line with `serde_json::from_slice` + `&RawValue` spans.
///
/// If the base line alone is damaged (not a recognized newer format version or different session)
/// and valid delta lines follow, those valid later lines are recovered with `stored = false` so
/// reads see them and the next write compacts them into a clean v1 base without losing history.
pub(super) fn scan_changes_file(file: &mut std::fs::File, session_id: &str, stored: bool) -> io::Result<ScanOutcome> {
    file.seek(SeekFrom::Start(0))?;
    let mut reader = BufReader::with_capacity(READER_BUF_BYTES, file);
    let mut line_buf: Vec<u8> = Vec::new();
    let mut bytes_read: u64 = 0;
    let mut max_record_bytes: usize = 0;

    let Some((n, had_nl)) = read_physical_line(&mut reader, &mut line_buf)? else {
        return Ok(ScanOutcome {
            state: ScanState::Uninterpretable(UninterpretableReason::Damaged),
            bytes_read: 0,
            #[cfg(test)]
            peak_line_buf_bytes: 0,
            #[cfg(test)]
            max_record_bytes: 0,
        });
    };
    bytes_read += n as u64;
    let base_slice = if had_nl { &line_buf[..line_buf.len() - 1] } else { &line_buf[..] };
    let base_parsed = parse_base_line_slice(base_slice, 0, session_id, stored, &mut max_record_bytes);

    let (mut index, damaged_base) = match base_parsed {
        BaseLineParsed::Valid(idx) => (idx, false),
        BaseLineParsed::UnsupportedVersion(v) => {
            return Ok(ScanOutcome {
                state: ScanState::Uninterpretable(UninterpretableReason::UnsupportedVersion(v)),
                bytes_read,
                #[cfg(test)]
                peak_line_buf_bytes: line_buf.capacity(),
                #[cfg(test)]
                max_record_bytes,
            });
        }
        BaseLineParsed::SessionMismatch => {
            return Ok(ScanOutcome {
                state: ScanState::Uninterpretable(UninterpretableReason::SessionMismatch),
                bytes_read,
                #[cfg(test)]
                peak_line_buf_bytes: line_buf.capacity(),
                #[cfg(test)]
                max_record_bytes,
            });
        }
        BaseLineParsed::Damaged => {
            if !had_nl {
                return Ok(ScanOutcome {
                    state: ScanState::Uninterpretable(UninterpretableReason::Damaged),
                    bytes_read,
                    #[cfg(test)]
                    peak_line_buf_bytes: line_buf.capacity(),
                    #[cfg(test)]
                    max_record_bytes,
                });
            }
            (ChangeIndex { stored: false, damaged_base: true, ..ChangeIndex::default() }, true)
        }
    };

    if had_nl {
        while let Some((n, delta_had_nl)) = read_physical_line(&mut reader, &mut line_buf)? {
            let line_start = bytes_read;
            bytes_read += n as u64;
            let delta_slice = if delta_had_nl { &line_buf[..line_buf.len() - 1] } else { &line_buf[..] };
            parse_delta_line_slice(delta_slice, line_start, session_id, &mut index, &mut max_record_bytes);
        }
    }

    if damaged_base && index.records.is_empty() && index.evicted_no_edits.is_empty() {
        return Ok(ScanOutcome {
            state: ScanState::Uninterpretable(UninterpretableReason::Damaged),
            bytes_read,
            #[cfg(test)]
            peak_line_buf_bytes: line_buf.capacity(),
            #[cfg(test)]
            max_record_bytes,
        });
    }
    index.file_size = bytes_read;
    Ok(ScanOutcome {
        state: ScanState::Valid(index),
        bytes_read,
        #[cfg(test)]
        peak_line_buf_bytes: line_buf.capacity(),
        #[cfg(test)]
        max_record_bytes,
    })
}

/// Single-pass full parse of an open file handle under identical physical-line framing and
/// `serde_json` acceptance rules, used only as the structural fallback when an unlocked external
/// writer mutates the file even while this process holds the session lock.
pub(super) fn parse_changes_full_from_file(file: &mut std::fs::File, session_id: &str) -> io::Result<Option<FullParseResult>> {
    file.seek(SeekFrom::Start(0))?;
    let mut reader = BufReader::with_capacity(READER_BUF_BYTES, file);
    let mut line_buf: Vec<u8> = Vec::new();
    let mut bytes_read: u64 = 0;

    let Some((n, had_nl)) = read_physical_line(&mut reader, &mut line_buf)? else {
        return Ok(None);
    };
    bytes_read += n as u64;
    let base_slice = if had_nl { &line_buf[..line_buf.len() - 1] } else { &line_buf[..] };

    let mut records: IndexMap<String, (Obj, RecordMeta)> = IndexMap::new();
    let mut evicted_no_edits: IndexSet<String> = IndexSet::new();
    let mut damaged_base = false;

    if let Ok(base) = serde_json::from_slice::<HashMap<String, &RawValue>>(base_slice) {
        if base.get("sessionId").and_then(|v| serde_json::from_str::<String>(v.get()).ok()).is_some_and(|named| named != session_id) {
            return Ok(None);
        }
        match base.get("version").and_then(|v| v.get().trim().parse::<u64>().ok()) {
            Some(v) if v != CHANGES_VERSION => return Ok(None),
            None => damaged_base = true,
            Some(_) => {}
        }
        if !damaged_base {
            match base.get("sessionId").and_then(|v| serde_json::from_str::<String>(v.get()).ok()) {
                Some(s) if s == session_id => {}
                Some(_) => return Ok(None),
                None => damaged_base = true,
            }
        }
        if !damaged_base {
            if let Some(raws) = base.get("records").and_then(|v| serde_json::from_str::<Vec<&RawValue>>(v.get()).ok()) {
                let line_ptr = base_slice.as_ptr() as usize;
                for raw in raws {
                    let raw_str = raw.get();
                    let rel = raw_str.as_ptr() as usize - line_ptr;
                    if let Some((id, rec, meta)) = decode_record_slice(raw_str.as_bytes(), rel as u64, session_id) {
                        records.insert(id, (rec, meta));
                    }
                }
                if let Some(evicted) = base.get("evictedNoEdits").and_then(|v| serde_json::from_str::<Vec<Value>>(v.get()).ok()) {
                    for gone in evicted.iter().filter_map(Value::as_str) {
                        if !gone.is_empty() && !records.contains_key(gone) {
                            evicted_no_edits.insert(gone.to_owned());
                        }
                    }
                }
            } else {
                damaged_base = true;
            }
        }
    } else {
        damaged_base = true;
    }

    if damaged_base && !had_nl {
        return Ok(None);
    }

    if had_nl {
        while let Some((n, delta_had_nl)) = read_physical_line(&mut reader, &mut line_buf)? {
            let line_start = bytes_read;
            bytes_read += n as u64;
            let delta_slice = if delta_had_nl { &line_buf[..line_buf.len() - 1] } else { &line_buf[..] };
            if delta_slice.is_empty() {
                continue;
            }
            let Ok(item) = serde_json::from_slice::<HashMap<String, &RawValue>>(delta_slice) else { continue };
            let Some(put_raw) = item.get("put") else { continue };
            let Some(evict_vals) = item.get("evict").and_then(|v| serde_json::from_str::<Vec<Value>>(v.get()).ok()) else { continue };
            let put_str = put_raw.get();
            let rel = put_str.as_ptr() as usize - delta_slice.as_ptr() as usize;
            let Some((id, rec, meta)) = decode_record_slice(put_str.as_bytes(), line_start + rel as u64, session_id) else { continue };
            for gone in evict_vals.iter().filter_map(Value::as_str) {
                if let Some((_, old_meta)) = records.shift_remove(gone)
                    && old_meta.is_no_edit
                {
                    evicted_no_edits.insert(gone.to_owned());
                }
            }
            if let Some(vals) = item.get("evictNoEdits").and_then(|v| serde_json::from_str::<Vec<Value>>(v.get()).ok()) {
                for gone in vals.iter().filter_map(Value::as_str) {
                    if !gone.is_empty() && !records.contains_key(gone) {
                        evicted_no_edits.insert(gone.to_owned());
                    }
                }
            }
            evicted_no_edits.shift_remove(&id);
            records.insert(id, (rec, meta));
        }
    }

    if damaged_base && records.is_empty() && evicted_no_edits.is_empty() {
        return Ok(None);
    }
    Ok(Some(FullParseResult { records, evicted_no_edits }))
}
