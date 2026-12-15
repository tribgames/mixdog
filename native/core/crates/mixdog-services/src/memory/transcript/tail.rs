//! `ingest/transcript-tail.mjs`: one incremental read of a transcript file - the bytes past the
//! persisted offset, split into complete JSONL lines, stored as conversation rows. The persisted
//! boundary only advances past lines fully consumed (stored or intentionally skipped); a transient
//! insert error stops the walk and leaves the boundary before the line, so the next sweep retries
//! it. A complete line that is not JSON (crash damage) is skipped, never a permanent stop.

use std::borrow::Cow;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use mixdog_js::{js_trim, json_parse};
use mixdog_rt::{CancellationToken, LaneToken, MaintenanceIo};

use super::rows::{TranscriptRow, cwd_from_transcript_path, transcript_row_from_line};
use super::{Position, TranscriptIngest};
use crate::memory::error::Result;
use crate::memory::project::resolve_project_id;

/// Bounded chunk size for streaming unread transcript bytes (matches `import::discovery::PREFIX_CHUNK_BYTES`).
pub(crate) const TAIL_CHUNK_BYTES: usize = 64 * 1024;

/// Gives the oldest `session:` row of the same session, role and text (stored by the session's own ingest) the transcript line's reference.
/// A reference that is already stored is left alone: that line was stored before.
const ADOPT_SESSION_ROW_SQL: &str = "UPDATE entries SET source_ref = $1
     WHERE id = (SELECT id FROM entries WHERE session_id = $2 AND role = $3 AND content = $4 AND source_ref LIKE 'session:%' ORDER BY id LIMIT 1)
       AND NOT EXISTS (SELECT 1 FROM entries WHERE source_ref = $1)";

struct TailStart {
    handle: Option<mixdog_fsio::File>,
    chunk: Vec<u8>,
    target_end: u64,
    bytes: f64,
    line_index: f64,
    generation: f64,
}

enum NextChunk {
    Data { handle: Option<mixdog_fsio::File>, buf: Vec<u8> },
    Truncated,
}

fn read_exact_or_eof(file: &mut mixdog_fsio::File, buf: &mut Vec<u8>, len: usize) -> std::io::Result<()> {
    buf.clear();
    buf.resize(len, 0);
    let mut filled = 0;
    while filled < len {
        match file.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    buf.truncate(filled);
    Ok(())
}

/// First bounded chunk appended since `prev`; none when there is nothing new. Keeps the opened
/// handle when more chunks remain so a concurrent replacement cannot mix two file generations.
/// A truncate or rewrite (size below the persisted offset) restarts at zero and bumps the
/// generation: the rewritten lines would otherwise reuse the same `transcript:<uuid>#<index>`
/// references and be dropped by `ON CONFLICT DO NOTHING`.
async fn read_first_chunk(lane: MaintenanceIo, path: &Path, prev: Position, chunk_bytes: usize) -> Result<Option<TailStart>> {
    let file = path.to_owned();
    let Position { mut bytes, mut line_index, mut generation } = prev;
    let job = lane
        .submit_wait(&CancellationToken::new(), move |lane| -> std::io::Result<Option<TailStart>> {
            let mut handle = match mixdog_fsio::File::open(lane, &file) {
                Ok(handle) => handle,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
            };
            let target_end = handle.metadata(lane)?.len();
            let size = target_end as f64;
            if size < bytes {
                bytes = 0.0;
                line_index = 0.0;
                generation += 1.0;
            }
            if size <= bytes {
                return Ok(None);
            }
            let start = bytes.max(0.0) as u64;
            let want = target_end.saturating_sub(start).min(chunk_bytes.max(1) as u64) as usize;
            handle.seek(SeekFrom::Start(start))?;
            let mut chunk = Vec::with_capacity(want);
            read_exact_or_eof(&mut handle, &mut chunk, want)?;
            let target_end = if chunk.len() < want { start + chunk.len() as u64 } else { target_end };
            let keep = (start + (chunk.len() as u64) < target_end && !chunk.is_empty()).then_some(handle);
            Ok(Some(TailStart { handle: keep, chunk, target_end, bytes, line_index, generation }))
        })
        .await
        .map_err(|e| std::io::Error::other(format!("{e:?}")))?;
    Ok(job.await.map_err(|e| std::io::Error::other(e.to_string()))??)
}

async fn read_next_chunk(lane: MaintenanceIo, mut handle: mixdog_fsio::File, offset: u64, target_end: u64, want: usize, mut buf: Vec<u8>) -> Result<NextChunk> {
    let job = lane
        .submit_wait(&CancellationToken::new(), move |lane| -> std::io::Result<NextChunk> {
            // An in-place shorter rewrite shrinks the open handle below the snapshotted end.
            if handle.metadata(lane)?.len() < target_end {
                return Ok(NextChunk::Truncated);
            }
            handle.seek(SeekFrom::Start(offset))?;
            read_exact_or_eof(&mut handle, &mut buf, want)?;
            if buf.len() < want {
                return Ok(NextChunk::Truncated);
            }
            let keep = (offset + (buf.len() as u64) < target_end).then_some(handle);
            Ok(NextChunk::Data { handle: keep, buf })
        })
        .await
        .map_err(|e| std::io::Error::other(format!("{e:?}")))?;
    Ok(job.await.map_err(|e| std::io::Error::other(e.to_string()))??)
}

/// Complete raw lines of `bytes` (without `\n`) with the on-disk bytes each one consumes. Scanning
/// raw bytes for `0x0A` never splits a UTF-8 multi-byte sequence; a final segment without a newline
/// is a line still being written and is re-read once the writer flushes.
fn complete_lines(bytes: &[u8]) -> impl Iterator<Item = (&[u8], f64)> {
    let mut rest = bytes;
    std::iter::from_fn(move || {
        let newline = rest.iter().position(|&b| b == b'\n')?;
        let raw = &rest[..newline];
        rest = &rest[newline + 1..];
        Some((raw, raw.len() as f64 + 1.0))
    })
}

/// Decodes one complete raw line (excluding `\n`), borrowing directly when it is valid UTF-8 with
/// no crash-damage NUL bytes.
fn decode_line(raw: &[u8]) -> Cow<'_, str> {
    let body = raw.strip_suffix(b"\r").unwrap_or(raw);
    let text = String::from_utf8_lossy(body);
    // A crash leaves NULs where data never reached disk, and the writer resumes after them.
    if text.contains('\0') { Cow::Owned(text.replace('\0', "")) } else { text }
}

struct LineCarry {
    buf: Vec<u8>,
    retain_cap: usize,
}

impl LineCarry {
    fn new(retain_cap: usize) -> Self {
        Self { buf: Vec::new(), retain_cap }
    }

    fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    fn finish_straddle(&mut self, chunk: &[u8]) -> Option<(f64, usize)> {
        if let Some(newline) = chunk.iter().position(|&b| b == b'\n') {
            self.buf.extend_from_slice(&chunk[..newline]);
            let consumed = self.buf.len() as f64 + 1.0;
            Some((consumed, newline + 1))
        } else {
            self.buf.extend_from_slice(chunk);
            None
        }
    }

    fn as_slice(&self) -> &[u8] {
        &self.buf
    }

    fn clear_after_line(&mut self) {
        if self.buf.capacity() > self.retain_cap {
            self.buf = Vec::new();
        } else {
            self.buf.clear();
        }
    }

    fn save_tail(&mut self, tail: &[u8]) {
        debug_assert!(self.buf.is_empty());
        self.buf.extend_from_slice(tail);
    }
}

enum ParsedLine {
    Blank,
    Damaged,
    Ignored,
    Row(TranscriptRow),
}

fn parse_transcript_line(raw: &[u8], now_ms: f64) -> ParsedLine {
    let line = decode_line(raw);
    if js_trim(&line).is_empty() {
        return ParsedLine::Blank;
    }
    let Ok(parsed) = json_parse(&line) else {
        return ParsedLine::Damaged;
    };
    match transcript_row_from_line(&parsed, now_ms) {
        Some(row) => ParsedLine::Row(row),
        None => ParsedLine::Ignored,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LineStep {
    Continue,
    Stop,
}

fn source_ref(uuid: &str, index: f64, generation: f64) -> String {
    let index = mixdog_js::number_to_string(index);
    if generation > 0.0 { format!("transcript:{uuid}#{index}@g{}", mixdog_js::number_to_string(generation)) } else { format!("transcript:{uuid}#{index}") }
}

/// No cwd resolves to COMMON (project NULL); the process cwd would misclassify rows. A read
/// that never ran is an error instead: the offset stays and the next sweep ingests the rows.
async fn project_of(ingest: &TranscriptIngest, path: &Path, cwd: Option<&Path>) -> Result<Option<String>> {
    let resolved = match cwd.filter(|c| !c.as_os_str().is_empty()) {
        Some(cwd) => Some(cwd.to_owned()),
        None => cwd_from_transcript_path(ingest.io.maintenance, path).await?,
    };
    Ok(match &resolved {
        Some(cwd) => resolve_project_id(ingest.io.durability, cwd).await?,
        None => None,
    })
}

/// A line the session's own ingest stored first (a `session:` row of the same message) is that row: it takes the line's
/// reference instead of a second copy coming back from recall. Otherwise the row is inserted; the count is the rows added.
async fn store_row(ingest: &TranscriptIngest, row: &TranscriptRow, reference: &str, uuid: &str, turn: i32, project_id: Option<&str>) -> Result<u64> {
    let adopted = ingest.db.execute(ADOPT_SESSION_ROW_SQL, &[&reference, &uuid, &row.role, &row.content]).await?;
    if adopted > 0 {
        return Ok(0);
    }
    let ts = row.ts_ms as i64;
    ingest
        .db
        .execute(
            "INSERT INTO entries(ts, role, content, source_ref, session_id, source_turn, project_id, time_source)
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
           ON CONFLICT DO NOTHING",
            &[&ts, &row.role, &row.content, &reference, &uuid, &turn, &project_id, &row.time_source],
        )
        .await
}

struct TailState<'a> {
    ingest: &'a TranscriptIngest,
    path: &'a Path,
    cwd: Option<&'a Path>,
    uuid: String,
    base: String,
    project_id: Option<Option<String>>,
    boundary: Position,
    index: f64,
    count: usize,
    inserts: usize,
}

impl TailState<'_> {
    async fn process_line(&mut self, raw: &[u8], consumed: f64) -> Result<LineStep> {
        match parse_transcript_line(raw, (self.ingest.now)() as f64) {
            ParsedLine::Blank => {
                self.boundary.bytes += consumed;
                return Ok(LineStep::Continue);
            }
            ParsedLine::Damaged => {
                // Complete lines never become valid: skip for good, or it blocks every line after it.
                mixdog_rt::memory_stderr!("[transcript-watch] skipped a damaged line in {}", self.base);
                self.boundary.bytes += consumed;
                return Ok(LineStep::Continue);
            }
            ParsedLine::Ignored => {
                self.index += 1.0;
            }
            ParsedLine::Row(row) => {
                self.index += 1.0;
                let reference = source_ref(&self.uuid, self.index, self.boundary.generation);
                // A fractional ms (a sub-millisecond second stamp) is not a BIGINT: the insert fails as it does in Node.
                if row.ts_ms.fract() != 0.0 {
                    mixdog_rt::memory_stderr!(
                        "[transcript-watch] insert error ({reference}): invalid input syntax for type bigint: \"{}\"",
                        mixdog_js::number_to_string(row.ts_ms)
                    );
                    return Ok(LineStep::Stop);
                }
                if self.project_id.is_none() {
                    self.project_id = Some(project_of(self.ingest, self.path, self.cwd).await?);
                }
                let project_id = self.project_id.as_ref().and_then(Option::as_deref);
                let inserted = store_row(self.ingest, &row, &reference, &self.uuid, self.index as i32, project_id).await;
                self.inserts += 1;
                // The kill-point matrix of a restart (`memory/tests/jobs.rs`): the process dies after its n-th insert
                // returned, before the position is saved. A no-op without the `kill-points` feature.
                mixdog_workspace::killpoint::hit(&format!("memory-transcript-insert:{}", self.inserts));
                match inserted {
                    Ok(n) if n > 0 => self.count += 1,
                    Ok(_) => {}
                    Err(error) => {
                        mixdog_rt::memory_stderr!("[transcript-watch] insert error ({reference}): {}", error.message());
                        return Ok(LineStep::Stop); // transient: the boundary stays before this line
                    }
                }
            }
        }
        self.boundary.bytes += consumed;
        self.boundary.line_index = self.index;
        Ok(LineStep::Continue)
    }
}

/// `ingestTranscriptTail`: the number of rows inserted.
pub async fn ingest_transcript_tail(ingest: &TranscriptIngest, path: &Path, cwd: Option<&Path>) -> Result<usize> {
    ingest_transcript_tail_chunked(ingest, path, cwd, TAIL_CHUNK_BYTES).await
}

async fn ingest_transcript_tail_chunked(ingest: &TranscriptIngest, path: &Path, cwd: Option<&Path>, chunk_bytes: usize) -> Result<usize> {
    let chunk_bytes = chunk_bytes.max(1);
    let key = path.to_string_lossy().into_owned();
    let Some(first) = read_first_chunk(ingest.io.maintenance, path, ingest.offsets.snapshot(&key), chunk_bytes).await? else { return Ok(0) };
    let start_bytes = first.bytes;
    let mut state = TailState {
        ingest,
        path,
        cwd,
        uuid: path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
        base: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
        project_id: None,
        boundary: Position { bytes: first.bytes, line_index: first.line_index, generation: first.generation },
        index: first.line_index,
        count: 0,
        inserts: 0,
    };
    let mut carry = LineCarry::new(chunk_bytes);
    let mut cursor = start_bytes.max(0.0) as u64;
    let mut handle = first.handle;
    let mut buf = first.chunk;
    let mut stopped = false;

    loop {
        if buf.is_empty() {
            break;
        }
        cursor += buf.len() as u64;
        let mut pos = 0usize;
        if !carry.is_empty() {
            match carry.finish_straddle(&buf) {
                Some((consumed, next_pos)) => {
                    let step = state.process_line(carry.as_slice(), consumed).await?;
                    carry.clear_after_line();
                    pos = next_pos;
                    if step == LineStep::Stop {
                        stopped = true;
                    }
                }
                None => pos = buf.len(),
            }
        }
        if !stopped {
            let mut remainder_start = pos;
            for (raw, consumed) in complete_lines(&buf[pos..]) {
                remainder_start += raw.len() + 1;
                if state.process_line(raw, consumed).await? == LineStep::Stop {
                    stopped = true;
                    break;
                }
            }
            if !stopped && remainder_start < buf.len() {
                carry.save_tail(&buf[remainder_start..]);
            }
        }
        if stopped || cursor >= first.target_end {
            break;
        }
        let Some(open_handle) = handle.take() else { break };
        let want = (first.target_end - cursor).min(chunk_bytes as u64) as usize;
        match read_next_chunk(ingest.io.maintenance, open_handle, cursor, first.target_end, want, buf).await {
            Ok(NextChunk::Data { handle: next_handle, buf: next_buf }) => {
                handle = next_handle;
                buf = next_buf;
            }
            Ok(NextChunk::Truncated) => {
                state.boundary = Position { bytes: 0.0, line_index: 0.0, generation: state.boundary.generation + 1.0 };
                break;
            }
            Err(error) => {
                if state.boundary.bytes > start_bytes {
                    ingest.offsets.set(&key, state.boundary);
                    ingest.offsets.persist(&ingest.db).await;
                }
                return Err(error);
            }
        }
    }
    drop(handle);

    ingest.offsets.set(&key, state.boundary);
    ingest.offsets.persist(&ingest.db).await;
    Ok(state.count)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test fixtures write temporary transcript files")]
mod tests {
    use super::*;

    fn split_chunked(data: &[u8], chunk_size: usize) -> (Vec<(String, f64)>, Vec<u8>, usize) {
        let mut carry = LineCarry::new(chunk_size);
        let mut out = Vec::new();
        for chunk in data.chunks(chunk_size) {
            let mut pos = 0;
            if !carry.is_empty() {
                match carry.finish_straddle(chunk) {
                    Some((consumed, next_pos)) => {
                        out.push((decode_line(carry.as_slice()).into_owned(), consumed));
                        carry.clear_after_line();
                        pos = next_pos;
                    }
                    None => pos = chunk.len(),
                }
            }
            let mut remainder_start = pos;
            for (raw, consumed) in complete_lines(&chunk[pos..]) {
                remainder_start += raw.len() + 1;
                out.push((decode_line(raw).into_owned(), consumed));
            }
            if remainder_start < chunk.len() {
                carry.save_tail(&chunk[remainder_start..]);
            }
        }
        let cap = carry.buf.capacity();
        (out, carry.buf, cap)
    }

    #[test]
    fn decode_line_borrows_valid_utf8_without_nul_and_strips_cr_and_nul() {
        let utf8 = "{\"text\":\"한국어 🚀\"}";
        assert!(matches!(decode_line(utf8.as_bytes()), Cow::Borrowed(s) if s == utf8));
        assert!(matches!(decode_line(b"hello\r"), Cow::Borrowed("hello")));
        assert!(matches!(decode_line(b"\0\0hello\r"), Cow::Owned(s) if s == "hello"));
        assert_eq!(decode_line(b"hi\xff!").as_ref(), "hi\u{FFFD}!");
    }

    #[test]
    fn chunked_framing_preserves_unicode_crlf_nul_and_partial_tail_across_every_split() {
        let line1 = "{\"content\":\"한국어 스트리밍 🚀\"}";
        let line2 = "{\"content\":\"after crlf\"}";
        let line3 = "{\"content\":\"after nul\"}";
        let partial = "{\"content\":\"반쪽짜리";
        let mut payload = Vec::new();
        payload.extend_from_slice(line1.as_bytes());
        payload.push(b'\n');
        payload.extend_from_slice(line2.as_bytes());
        payload.extend_from_slice(b"\r\n");
        payload.push(b'\n');
        payload.extend_from_slice(b"\0\0");
        payload.extend_from_slice(line3.as_bytes());
        payload.push(b'\n');
        let complete_bytes = payload.len() as f64;
        payload.extend_from_slice(partial.as_bytes());

        let expected = vec![
            (line1.to_owned(), (line1.len() + 1) as f64),
            (line2.to_owned(), (line2.len() + 2) as f64),
            (String::new(), 1.0),
            (line3.to_owned(), (line3.len() + 3) as f64),
        ];
        for chunk_size in 1..=32 {
            let (lines, tail, _) = split_chunked(&payload, chunk_size);
            assert_eq!(lines, expected, "chunk_size={chunk_size}");
            let total_consumed: f64 = lines.iter().map(|(_, n)| *n).sum();
            assert_eq!(total_consumed, complete_bytes, "chunk_size={chunk_size}");
            assert_eq!(tail, partial.as_bytes(), "chunk_size={chunk_size}");
        }
    }

    #[test]
    fn oversized_line_spanning_multiple_chunks_releases_carry_capacity_after_completion() {
        let long = "한".repeat(40);
        let short = "ok";
        let payload = format!("{long}\n{short}\n");
        let (lines, tail, cap) = split_chunked(payload.as_bytes(), 16);
        assert_eq!(lines, vec![(long.clone(), (long.len() + 1) as f64), (short.to_owned(), (short.len() + 1) as f64)]);
        assert!(tail.is_empty());
        assert!(cap <= 16, "oversized carry buffer was retained: cap={cap}");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn chunk_reader_streams_reuses_buffer_handles_truncation_and_vanished_file() {
        let lane = mixdog_rt::testing::tokens().maintenance_io;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("stream.jsonl");
        let payload = "alpha-한글\n".repeat(30);
        std::fs::write(&file, &payload).unwrap();

        let first = read_first_chunk(lane, &file, Position { bytes: 0.0, line_index: 0.0, generation: 0.0 }, 32).await.unwrap().expect("unread");
        assert_eq!(first.target_end as usize, payload.len());
        assert_eq!(first.chunk.len(), 32);

        let mut collected = first.chunk.clone();
        let mut cursor = first.chunk.len() as u64;
        let mut handle = first.handle;
        let mut buf = first.chunk;
        let initial_cap = buf.capacity();
        while cursor < first.target_end {
            let want = (first.target_end - cursor).min(32) as usize;
            let open = handle.take().expect("open handle for remaining chunks");
            match read_next_chunk(lane, open, cursor, first.target_end, want, buf).await.unwrap() {
                NextChunk::Data { handle: next_handle, buf: next_buf } => {
                    handle = next_handle;
                    buf = next_buf;
                }
                NextChunk::Truncated => panic!("unexpected truncation"),
            }
            assert!(!buf.is_empty());
            assert_eq!(buf.capacity(), initial_cap, "chunk buffer should be reused without reallocating");
            collected.extend_from_slice(&buf);
            cursor += buf.len() as u64;
        }
        assert!(handle.is_none(), "final chunk closes the handle");
        assert_eq!(collected, payload.as_bytes());

        // Caught up: nothing to read.
        assert!(read_first_chunk(lane, &file, Position { bytes: payload.len() as f64, line_index: 30.0, generation: 0.0 }, 32).await.unwrap().is_none());

        // Shorter rewrite resets offset and bumps generation.
        std::fs::write(&file, "short\n").unwrap();
        let reset =
            read_first_chunk(lane, &file, Position { bytes: payload.len() as f64, line_index: 30.0, generation: 0.0 }, 32).await.unwrap().expect("rewritten");
        assert_eq!((reset.bytes, reset.line_index, reset.generation), (0.0, 0.0, 1.0));
        assert_eq!(reset.chunk, b"short\n");
        assert!(reset.handle.is_none());

        // Missing file returns None.
        std::fs::remove_file(&file).unwrap();
        assert!(read_first_chunk(lane, &file, Position { bytes: 0.0, line_index: 0.0, generation: 0.0 }, 32).await.unwrap().is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn open_handle_preserves_single_source_on_replace_and_detects_inplace_shrink() {
        let lane = mixdog_rt::testing::tokens().maintenance_io;
        let dir = tempfile::tempdir().unwrap();
        let gen_a = format!("{}\n", "a".repeat(63)).repeat(4);
        let gen_b = format!("{}\n", "b".repeat(63)).repeat(2);
        assert_eq!((gen_a.len(), gen_b.len()), (256, 128));

        let replaced = dir.path().join("replaced.jsonl");
        std::fs::write(&replaced, &gen_a).unwrap();
        let first = read_first_chunk(lane, &replaced, Position { bytes: 0.0, line_index: 0.0, generation: 0.0 }, 64).await.unwrap().expect("gen A");
        assert_eq!(first.chunk.len(), 64);
        let tmp = dir.path().join("replaced.tmp");
        std::fs::write(&tmp, &gen_b).unwrap();
        if std::fs::rename(&tmp, &replaced).is_ok() {
            let mut seen = first.chunk.clone();
            let mut cursor = first.chunk.len() as u64;
            let mut handle = first.handle;
            let mut buf = first.chunk;
            while cursor < first.target_end {
                let want = (first.target_end - cursor).min(64) as usize;
                let open = handle.take().expect("handle");
                match read_next_chunk(lane, open, cursor, first.target_end, want, buf).await.unwrap() {
                    NextChunk::Data { handle: next_handle, buf: next_buf } => {
                        handle = next_handle;
                        buf = next_buf;
                    }
                    NextChunk::Truncated => panic!("atomic replace must not truncate open handle"),
                }
                seen.extend_from_slice(&buf);
                cursor += buf.len() as u64;
            }
            drop(handle);
            assert_eq!(seen, gen_a.as_bytes());
            let next_gen = read_first_chunk(lane, &replaced, Position { bytes: 256.0, line_index: 4.0, generation: 0.0 }, 64).await.unwrap().expect("gen B");
            assert_eq!((next_gen.bytes, next_gen.line_index, next_gen.generation), (0.0, 0.0, 1.0));
            assert_eq!(next_gen.chunk, &gen_b.as_bytes()[..64]);
            drop(next_gen);
        } else {
            drop(first);
            let _ = std::fs::remove_file(&tmp);
        }

        let overwritten = dir.path().join("overwritten.jsonl");
        std::fs::write(&overwritten, &gen_a).unwrap();
        let first = read_first_chunk(lane, &overwritten, Position { bytes: 0.0, line_index: 0.0, generation: 0.0 }, 64).await.unwrap().expect("gen A");
        std::fs::write(&overwritten, &gen_b).unwrap();
        let open = first.handle.expect("open handle");
        let next = read_next_chunk(lane, open, 64, first.target_end, 64, first.chunk).await.unwrap();
        assert!(matches!(next, NextChunk::Truncated));
    }
}
