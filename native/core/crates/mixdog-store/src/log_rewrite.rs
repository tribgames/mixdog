//! A session's log rewritten with some records replaced (FORMAT.md §13): a value marked
//! sensitive after records holding it were written leaves no readable copy in the log, in the
//! blobs its records moved out of line, or (through the caller's index step) in the index.
//!
//! The rewrite keeps every frame's ordinal and file; only the replaced records' payloads and
//! the positions the checkpoints carry change. Its parts live in `<D>/sessions-rewrite/<id>/`:
//! `intent` (the replacement payloads by ordinal, none holding a marked value), `building/` and
//! `new/` (the rewritten log, before and after it is whole), `old/` (the session's former
//! folder). The session folder is replaced as one unit, so no reader of `sessions/<id>/` (this
//! process, a rebuild, an older build) ever lists files of two generations.
//!
//! | Step | Kill before it completes leaves | The next start (before any session opens) | A reader in this process |
//! |---|---|---|---|
//! | 1 plan: replacements computed, their blobs published | the old log; maybe unreferenced redacted blobs (reclaimed by the collector once unreferenced) | removes the rewrite folder; the marks died with the process, as Node's | reads the old log |
//! | 2 `intent` published (the rewrite is decided) | old log + intent | builds, swaps, rebuilds the rows, clears | reads the old log |
//! | 3 `building/` written, renamed to `new/` | old log + intent (+ partial `building/`) | drops `building/`/`new/`, builds again from the log and the intent | reads the old log |
//! | 4 `sessions/<id>` renamed to `old/` | intent + `new/` + `old/`, no session folder | renames `new/` to `sessions/<id>` (no `new/`: `old/` back, then step 3) | waits: the store's read gate is held from here to step 8 |
//! | 5 `new/` renamed to `sessions/<id>` | new log + intent + `old/` | rebuilds the rows, clears | waits |
//! | 6 index rows rebuilt from the new log, WAL truncated (no blob deleted here; collector reclaims after step 8) | new log + intent + `old/` | the same again (each part is idempotent) | waits |
//! | 7 `intent` removed | new log + `old/` | removes the rewrite folder | waits |
//! | 8 rewrite folder removed | new log | nothing | reads the new log and the new rows |
//!
//! An older build knows none of this: it sees the old log whole, the new log whole, or (a kill
//! between steps 4 and 5) no folder for the session, never a mix; this build's next start puts
//! the session back before anything reads it.
//!
//! The memory database's part (`mixdog-services` `session_search/db.rs` `SessionSearchDb::replace`
//! and `scrub`), run by the session's search queue after the same mark:
//!
//! | Step | Kill before it completes leaves | The next start (`SessionSearchDb::open`, before the schema is used) | A reader of the search rows |
//! |---|---|---|---|
//! | M1 the rows holding the value replaced and the owed scrub recorded (`session_search.scrub`), one transaction | the old rows (the marks died with the process, as Node's) | nothing | the old rows |
//! | M2 `VACUUM FULL session_search.messages` (table, TOAST and indexes written anew from the live rows) | the new rows; the old row versions in the table files and the WAL; the scrub row | M2-M4 | the new rows (waits on the table lock while M2 runs) |
//! | M3 `pg_switch_wal()`, `CHECKPOINT`: the segments before the new redo point are removed (`wal_recycle = off`) | the old row versions in the WAL only; the scrub row | M2-M4 (M2 again is cheap) | the new rows |
//! | M4 the scrub row deleted | nothing of the value | nothing | the new rows |
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "log file I/O runs only in lane jobs (lane proof arguments)")]

use std::collections::HashMap;
use std::io;
use std::io::Read;
use std::path::Path;
use std::path::PathBuf;

use mixdog_rt::InLane;

use crate::blobs::BlobStore;
use crate::encode::encode_record;
use crate::fold::resolve_slot;
use crate::framing;
use crate::fsio;
use crate::fsio::IoError;
use crate::fsio::IoOp;
use crate::fsio::WriteLane;
use crate::fsio::err;
use crate::log::ForwardEnd;
use crate::log::WriterIo;
use crate::log::is_group_file;
use crate::log::list_logs;
use crate::log::log_name;
use crate::log::ordinal_of;
use crate::log::read_forward_unlaned;
use crate::schema::blob::BodyBlob;
use crate::schema::blob::Slot;
use crate::schema::checkpoint::CheckpointState;
use crate::schema::checkpoint::FramePos;
use crate::schema::frame::FRAME_OVERHEAD;
use crate::schema::frame::GROUP_MARKER_LEN;
use crate::schema::frame::ORDINAL_DIGITS;
use crate::schema::frame::group_file_head;
use crate::schema::frame::parse_group_file_head;
use crate::schema::record::CheckpointRecord;
use crate::schema::record::Record;
use crate::schema::record::Refs;

/// `<D>/sessions-rewrite/<id>/`: the parts of a session's unfinished log rewrite.
pub const REWRITE_DIR: &str = "sessions-rewrite";
/// The replacement payloads; published, the rewrite is decided.
const INTENT_FILE: &str = "intent";
const BUILDING_DIR: &str = "building";
const NEW_DIR: &str = "new";
const OLD_DIR: &str = "old";

#[derive(Debug, thiserror::Error)]
pub enum RewriteError {
    #[error(transparent)]
    Io(#[from] IoError),
    #[error("session log not rewritable: {0}")]
    Log(String),
    /// The index step failed; the next attempt or start does it again.
    #[error("index: {0}")]
    Index(String),
    /// A test stopped the rewrite at a step, leaving what a kill there leaves.
    #[cfg(test)]
    #[error("stopped at {0:?}")]
    Stopped(Step),
}

/// The boundaries of a rewrite (the module's step table), each reported before it is taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Intent,
    /// Writing rewritten log file `n` into `building/`.
    Build(u32),
    /// `building/` whole; renaming it to `new/`.
    Built,
    MoveOld,
    MoveNew,
    Index,
    DropIntent,
    DropFolder,
}

type Hook<'a> = &'a mut dyn FnMut(Step) -> Result<(), RewriteError>;

/// The index step: the session's rows rebuilt from its new log.
pub type IndexStep<'a> = &'a mut dyn FnMut() -> Result<(), String>;

fn stage_dir(data: &Path, session: &str) -> PathBuf {
    data.join(REWRITE_DIR).join(session)
}

fn session_dir(data: &Path, session: &str) -> PathBuf {
    data.join("sessions").join(session)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Intent {
    v: u32,
    /// (ordinal, the record payload that replaces the frame's).
    frames: Vec<(u64, String)>,
}

/// Where a session's rewrite stands, read from what is on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pending {
    /// No rewrite folder.
    Clean,
    /// A folder with no intent (a plan cut short, or a rewrite past step 7): removed.
    Leftover,
    /// Steps 3-4 next.
    Planned,
    /// Step 5 next.
    Moved,
    /// Step 6 next.
    Swapped,
}

pub fn pending<L: WriteLane>(_lane: &InLane<L>, data: &Path, session: &str) -> Result<Pending, IoError> {
    pending_unlaned(data, session)
}

enum Expected {
    Directory,
    File,
}

fn present(path: &Path, expected: Expected) -> Result<bool, IoError> {
    // Don't follow links: a dangling link at a rewrite path isn't an absent entry.
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(err(IoOp::Read, path)(e)),
    };
    let (matches, message) = match expected {
        Expected::Directory => (metadata.is_dir(), "expected a rewrite directory"),
        Expected::File => (metadata.is_file(), "expected a regular rewrite intent file"),
    };
    if !matches {
        return Err(err(IoOp::Read, path)(io::Error::new(io::ErrorKind::InvalidData, message)));
    }
    Ok(true)
}

fn pending_unlaned(data: &Path, session: &str) -> Result<Pending, IoError> {
    let rewrites = data.join(REWRITE_DIR);
    let root = rewrites.join(session);
    if !present(&rewrites, Expected::Directory)? || !present(&root, Expected::Directory)? {
        return Ok(Pending::Clean);
    }
    if !present(&root.join(INTENT_FILE), Expected::File)? {
        return Ok(Pending::Leftover);
    }
    let old = present(&root.join(OLD_DIR), Expected::Directory)?;
    let live = present(&data.join("sessions"), Expected::Directory)? && present(&session_dir(data, session), Expected::Directory)?;
    Ok(match (old, live) {
        (false, true) => Pending::Planned,
        (false, false) => Pending::Leftover,
        (true, false) => Pending::Moved,
        (true, true) => Pending::Swapped,
    })
}

/// Every slot of `record` (all kinds: the match has no wildcard, so a new kind is a decision), read back inline when
/// out of line; the slot's own blob leaves the record's `refs` with it (the encode names the blob the new body needs).
fn inline(record: &Record, blobs: &BlobStore) -> Result<Record, String> {
    let mut resolve = |b: &BodyBlob| blobs.read_unlaned(&b.descriptor().digest).map_err(|e| e.to_string());
    fn own<T: serde::de::DeserializeOwned + Clone>(
        slot: &mut Slot<T>,
        refs: Option<&mut Refs>,
        resolve: &mut crate::fold::ResolveBody<'_>,
    ) -> Result<(), String> {
        if let Slot::Blob(blob) = slot {
            let digest = blob.descriptor().digest.clone();
            *slot = Slot::Inline(resolve_slot(slot, resolve)?);
            if let Some(refs) = refs {
                *refs = Refs::try_from(refs.as_slice().iter().filter(|d| **d != digest).cloned().collect::<Vec<_>>())?;
            }
        }
        Ok(())
    }
    let mut out = record.clone();
    match &mut out {
        Record::Session(r) => own(&mut r.header, None, &mut resolve)?,
        Record::Meta(r) => own(&mut r.change, None, &mut resolve)?,
        Record::Item(r) => {
            own(&mut r.body, Some(&mut r.refs), &mut resolve)?;
            if let Some(prompt) = &mut r.prompt {
                own(prompt, Some(&mut r.refs), &mut resolve)?;
            }
        }
        Record::Amend(r) => own(&mut r.body, Some(&mut r.refs), &mut resolve)?,
        Record::Compacted(r) => own(&mut r.replacement, None, &mut resolve)?,
        Record::Checkpoint(r) => {
            own(&mut r.state, None, &mut resolve)?;
            // The header values the state keeps out of line are its content too: a value marked sensitive is replaced in
            // them, and the record is written again with what changed (`encode_record`).
            if let Slot::Inline(state) = &mut r.state {
                *state = crate::encode::checkpoint_in_line(state.clone(), &mut resolve)?;
            }
        }
        Record::Run(r) => {
            if let Some(detail) = &mut r.detail {
                own(detail, None, &mut resolve)?;
            }
        }
        Record::Approval(r) => {
            if let Some(body) = &mut r.body {
                own(body, None, &mut resolve)?;
            }
        }
        Record::Queue(r) => {
            if let Some(entry) = &mut r.entry {
                own(entry, None, &mut resolve)?;
            }
        }
        Record::Op(r) => {
            if let Some(detail) = &mut r.detail {
                own(detail, None, &mut resolve)?;
            }
        }
        Record::ModelSwitch(r) => own(&mut r.entry, None, &mut resolve)?,
        Record::Draft(r) => own(&mut r.body, None, &mut resolve)?,
        Record::WorkStop(r) => {
            if let Some(body) = &mut r.body {
                own(body, None, &mut resolve)?;
            }
        }
        Record::Rewind(_) => {}
    }
    Ok(out)
}

/// One log file and its committed frames (a torn tail, unacknowledged, ends the file).
struct LogFile {
    file_no: u32,
    bytes: Vec<u8>,
    frames: Vec<(Record, FramePos, u64)>,
}

fn scan_file(dir: &Path, file_no: u32, prefix: &[u8], size: u64) -> Result<Vec<(Record, FramePos, u64)>, RewriteError> {
    let first = ordinal_of(prefix).ok_or_else(|| RewriteError::Log(format!("{}: no frame header", dir.join(log_name(file_no)).display())))?;
    let mut from = FramePos { ordinal: first, file_no, offset: 0 };
    let mut frames = Vec::new();
    loop {
        let read = read_forward_unlaned(dir, from, size).map_err(log_error)?;
        frames.extend(read.frames);
        match read.next {
            ForwardEnd::More(next) if next.file_no == file_no => from = next,
            ForwardEnd::More(_) | ForwardEnd::Done { .. } => return Ok(frames),
            ForwardEnd::Damaged(damage) => return Err(RewriteError::Log(format!("damaged at {damage:?}"))),
        }
    }
}

fn read_log(dir: &Path) -> Result<Vec<LogFile>, RewriteError> {
    let mut out = Vec::new();
    for file_no in list_logs(dir).map_err(log_error)? {
        let path = dir.join(log_name(file_no));
        let bytes = std::fs::read(&path).map_err(err(IoOp::Read, &path))?;
        let frames = scan_file(dir, file_no, &bytes, bytes.len() as u64)?;
        out.push(LogFile { file_no, bytes, frames });
    }
    Ok(out)
}

/// The checkpoint's frame positions where the rewritten frames are; `None` when none moved.
fn moved_state(state: &CheckpointState, moved: &HashMap<u64, FramePos>) -> Option<CheckpointState> {
    let at = |pos: FramePos| moved.get(&pos.ordinal).copied().unwrap_or(pos);
    let mut next = state.clone();
    next.context = next.context.map(at);
    for run in &mut next.runs {
        run.started = at(run.started);
    }
    for approval in &mut next.approvals {
        approval.requested = at(approval.requested);
    }
    for entry in &mut next.queue {
        entry.enqueued = at(entry.enqueued);
        entry.updated = entry.updated.map(at);
    }
    (next != *state).then_some(next)
}

fn log_error(e: impl std::fmt::Display) -> RewriteError {
    RewriteError::Log(e.to_string())
}

/// Steps 1-2: every committed record of `session`'s log through `replace` (its slots inline; `None` keeps it), the
/// replacements' blobs published, then the intent. `false` when no record changes: nothing is written.
pub fn plan<L: WriteLane>(
    _lane: &InLane<L>,
    data: &Path,
    session: &str,
    io: &dyn WriterIo,
    blobs: &BlobStore,
    replace: &mut dyn FnMut(&Record) -> Option<Record>,
) -> Result<bool, RewriteError> {
    plan_with(data, session, io, blobs, replace, &mut |_| Ok(()))
}

fn plan_with(
    data: &Path,
    session: &str,
    io: &dyn WriterIo,
    blobs: &BlobStore,
    replace: &mut dyn FnMut(&Record) -> Option<Record>,
    hook: Hook<'_>,
) -> Result<bool, RewriteError> {
    let _layout = crate::blob_gc::layout_mutation();
    let mut blob_pin = crate::blob_gc::PinGuard::new();
    let mut frames = Vec::new();
    let dir = session_dir(data, session);
    for file_no in list_logs(&dir).map_err(log_error)? {
        // Only the builder needs the original frame bytes. Planning reads the ordinal prefix and lets the
        // committed-frame reader do the full read, one file at a time (including pre-group migrated logs).
        let path = dir.join(log_name(file_no));
        let mut file = std::fs::File::open(&path).map_err(err(IoOp::Open, &path))?;
        let size = file.metadata().map_err(err(IoOp::Read, &path))?.len();
        let mut prefix = [0; ORDINAL_DIGITS];
        file.read_exact(&mut prefix).map_err(err(IoOp::Read, &path))?;
        drop(file);
        for (record, pos, _) in scan_file(&dir, file_no, &prefix, size)? {
            let Some(next) = replace(&inline(&record, blobs).map_err(RewriteError::Log)?) else { continue };
            let encoded = encode_record(next).map_err(log_error)?;
            for blob in encoded.blobs() {
                blob_pin.pin_one(&blob.digest);
                blobs.put_unlaned(&blob.bytes, |p, b| io.publish(p, b)).map_err(log_error)?;
            }
            frames.push((pos.ordinal, String::from_utf8(encoded.payload().to_vec()).map_err(log_error)?));
        }
    }
    if frames.is_empty() {
        return Ok(false);
    }
    hook(Step::Intent)?;
    let intent = serde_json::to_vec(&Intent { v: 1, frames }).map_err(log_error)?;
    fsio::publish_file_unlaned(&stage_dir(data, session).join(INTENT_FILE), &intent)?;
    drop(blob_pin);
    Ok(true)
}

/// Step 3: the session's log as it is now, each frame the intent names replaced and every checkpoint's positions
/// where the frames are in the new files, written to `building/` and renamed `new/` once whole.
fn build_with(data: &Path, session: &str, io: &dyn WriterIo, blobs: &BlobStore, hook: Hook<'_>) -> Result<(), RewriteError> {
    let _layout = crate::blob_gc::layout_mutation();
    let mut blob_pin = crate::blob_gc::PinGuard::new();
    let root = stage_dir(data, session);
    let intent_path = root.join(INTENT_FILE);
    let intent: Intent = serde_json::from_slice(&std::fs::read(&intent_path).map_err(err(IoOp::Read, &intent_path))?).map_err(log_error)?;
    let replacements: HashMap<u64, String> = intent.frames.into_iter().collect();
    let (building, new) = (root.join(BUILDING_DIR), root.join(NEW_DIR));
    remove_dir(&building)?;
    remove_dir(&new)?;
    let mut moved: HashMap<u64, FramePos> = HashMap::new();
    // The checkpoints' blobs, published before the files naming them.
    let files = read_log(&session_dir(data, session))?;
    let numbers: Vec<u32> = files.iter().map(|f| f.file_no).collect();
    for file in files {
        let mut rewritten = |record: &Record, pos: &FramePos, moved: &HashMap<u64, FramePos>| -> Result<Option<Vec<u8>>, RewriteError> {
            let mut payload = replacements.get(&pos.ordinal).map(|p| p.as_bytes().to_vec());
            let replaced = payload.as_deref().map(serde_json::from_slice::<Record>).transpose().map_err(log_error)?;
            if let Record::Checkpoint(checkpoint) = replaced.as_ref().unwrap_or(record) {
                let mut resolve = |b: &BodyBlob| blobs.read_unlaned(&b.descriptor().digest).map_err(|e| e.to_string());
                let state: CheckpointState = resolve_slot(&checkpoint.state, &mut resolve).map_err(RewriteError::Log)?;
                if let Some(state) = moved_state(&state, moved) {
                    let encoded = encode_record(Record::Checkpoint(CheckpointRecord { state: Slot::Inline(state) })).map_err(log_error)?;
                    for blob in encoded.blobs() {
                        blob_pin.pin_one(&blob.digest);
                        blobs.put_unlaned(&blob.bytes, |p, b| io.publish(p, b)).map_err(log_error)?;
                    }
                    payload = Some(encoded.payload().to_vec());
                }
            }
            Ok(payload)
        };
        let original = |pos: &FramePos, frame_len: u64| &file.bytes[pos.offset as usize..(pos.offset + frame_len) as usize];
        let out = if is_group_file(&numbers, file.file_no) {
            // The head frame names the members' length and SHA-256, so it is written last, over the rewritten members.
            let ((head, head_pos, head_len), members) = file.frames.split_first().ok_or_else(|| RewriteError::Log("group file without a head".into()))?;
            let checkpoint = match rewritten(head, head_pos, &moved)? {
                Some(payload) => payload,
                None => {
                    let payload = framing::check_frame(original(head_pos, *head_len), head_pos.ordinal).map_err(|e| log_error(format!("{e:?}")))?;
                    parse_group_file_head(payload).map_err(|e| log_error(format!("{e:?}")))?.1.to_vec()
                }
            };
            let head_frame_len = (GROUP_MARKER_LEN + 1 + checkpoint.len() + FRAME_OVERHEAD) as u64;
            moved.insert(head_pos.ordinal, FramePos { ordinal: head_pos.ordinal, file_no: file.file_no, offset: 0 });
            let mut body = Vec::new();
            for (record, pos, frame_len) in members {
                let offset = head_frame_len + body.len() as u64;
                match rewritten(record, pos, &moved)? {
                    Some(payload) => framing::encode_into(&mut body, pos.ordinal, &payload),
                    None => body.extend_from_slice(original(pos, *frame_len)),
                }
                moved.insert(pos.ordinal, FramePos { ordinal: pos.ordinal, file_no: file.file_no, offset });
            }
            let mut out = Vec::with_capacity(head_frame_len as usize + body.len());
            framing::encode_into(&mut out, head_pos.ordinal, &group_file_head(members.len() as u64, &body, &checkpoint));
            out.extend_from_slice(&body);
            out
        } else {
            let mut out = Vec::with_capacity(file.bytes.len());
            for (record, pos, frame_len) in &file.frames {
                let offset = out.len() as u64;
                match rewritten(record, pos, &moved)? {
                    Some(payload) => framing::encode_into(&mut out, pos.ordinal, &payload),
                    None => out.extend_from_slice(original(pos, *frame_len)),
                }
                moved.insert(pos.ordinal, FramePos { ordinal: pos.ordinal, file_no: file.file_no, offset });
            }
            out
        };
        hook(Step::Build(file.file_no))?;
        io.publish(&building.join(log_name(file.file_no)), &out)?;
    }
    hook(Step::Built)?;
    fsio::durable_rename(&building, &new)?;
    drop(blob_pin);
    Ok(())
}

/// Steps 4-5: the session's folder moved to `old/`, then `new/` put in its place.
fn swap_with(data: &Path, session: &str, hook: Hook<'_>) -> Result<(), RewriteError> {
    let root = stage_dir(data, session);
    hook(Step::MoveOld)?;
    fsio::durable_rename(&session_dir(data, session), &root.join(OLD_DIR))?;
    move_new(data, session, hook)
}

fn move_new(data: &Path, session: &str, hook: Hook<'_>) -> Result<(), RewriteError> {
    hook(Step::MoveNew)?;
    fsio::durable_rename(&stage_dir(data, session).join(NEW_DIR), &session_dir(data, session))?;
    Ok(())
}

/// Steps 6-8 over a session whose new log is in place. A rewrite takes references out of the log; it deletes no blob
/// directly (unreferenced slot blobs become eligible for `blob_gc` once the rewrite folder is removed).
fn finish_with(data: &Path, session: &str, index: IndexStep<'_>, hook: Hook<'_>) -> Result<(), RewriteError> {
    let _layout = crate::blob_gc::layout_mutation();
    let root = stage_dir(data, session);
    hook(Step::Index)?;
    index().map_err(RewriteError::Index)?;
    hook(Step::DropIntent)?;
    let intent = root.join(INTENT_FILE);
    std::fs::remove_file(&intent).map_err(err(IoOp::Remove, &intent))?;
    fsio::sync_dir(&root)?;
    hook(Step::DropFolder)?;
    remove_dir(&root)?;
    crate::blob_gc::note_reclaimable();
    Ok(())
}

/// Steps 3-8 from wherever the session's rewrite stands (a no-op when there is none). The caller keeps every reader of
/// the session's log and index rows out meanwhile and holds no handle on its log files.
pub fn settle<L: WriteLane>(
    _lane: &InLane<L>,
    data: &Path,
    session: &str,
    io: &dyn WriterIo,
    blobs: &BlobStore,
    index: IndexStep<'_>,
) -> Result<(), RewriteError> {
    settle_with(data, session, io, blobs, index, &mut |_| Ok(()))
}

fn settle_with(data: &Path, session: &str, io: &dyn WriterIo, blobs: &BlobStore, index: IndexStep<'_>, hook: Hook<'_>) -> Result<(), RewriteError> {
    settle_files(data, session, io, blobs, hook)?;
    if pending_unlaned(data, session)? == Pending::Swapped {
        finish_with(data, session, index, hook)?;
    }
    Ok(())
}

/// Steps 3-5 from wherever the rewrite stands: what is left is step 6 on (`Swapped`) or nothing.
fn settle_files(data: &Path, session: &str, io: &dyn WriterIo, blobs: &BlobStore, hook: Hook<'_>) -> Result<(), RewriteError> {
    let _writing = crate::log_epoch::writing(session);
    let _layout = crate::blob_gc::layout_mutation();
    let root = stage_dir(data, session);
    match pending_unlaned(data, session)? {
        Pending::Clean | Pending::Swapped => {}
        Pending::Leftover => remove_dir(&root)?,
        Pending::Moved if present(&root.join(NEW_DIR), Expected::Directory)? => move_new(data, session, hook)?,
        Pending::Moved => {
            // No whole new log to put in place: the old folder goes back and the rewrite is built again.
            fsio::durable_rename(&root.join(OLD_DIR), &session_dir(data, session))?;
            build_with(data, session, io, blobs, hook)?;
            swap_with(data, session, hook)?;
        }
        Pending::Planned => {
            build_with(data, session, io, blobs, hook)?;
            swap_with(data, session, hook)?;
        }
    }
    Ok(())
}

/// A rewrite cut short in this process before step 5: the session's old folder back in place if it was moved, so
/// the session goes on over its old log; the intent stays and the next attempt or start builds again.
pub fn undo_move<L: WriteLane>(_lane: &InLane<L>, data: &Path, session: &str) -> Result<(), IoError> {
    let _writing = crate::log_epoch::writing(session);
    let _layout = crate::blob_gc::layout_mutation();
    if pending_unlaned(data, session)? == Pending::Moved {
        fsio::durable_rename(&stage_dir(data, session).join(OLD_DIR), &session_dir(data, session))?;
    }
    Ok(())
}

fn remove_dir(dir: &Path) -> Result<(), IoError> {
    match std::fs::remove_dir_all(dir) {
        Ok(()) => fsio::sync_dir(dir.parent().expect("a rewrite part in its parent")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(err(IoOp::Remove, dir)(e)),
    }
}

/// The first part of a start's recovery, before the index opens: every session's rewrite settled up to step 5.
/// Returns the sessions whose step 6 on is still to do (`finish` once the index is open), in name order. A rewrite
/// that cannot be settled fails the start, as any data-dir write that cannot be made does: its session would
/// otherwise open over a log the rewrite was decided to replace.
pub fn recover<L: WriteLane>(_lane: &InLane<L>, data: &Path, io: &dyn WriterIo, blobs: &BlobStore) -> Result<Vec<String>, RewriteError> {
    recover_with(data, io, blobs, &mut |_| Ok(()))
}

fn recover_with(data: &Path, io: &dyn WriterIo, blobs: &BlobStore, hook: Hook<'_>) -> Result<Vec<String>, RewriteError> {
    let root = data.join(REWRITE_DIR);
    if !present(&root, Expected::Directory)? {
        return Ok(Vec::new());
    }
    let entries = std::fs::read_dir(&root).map_err(err(IoOp::List, &root))?;
    let mut sessions = Vec::new();
    for entry in entries {
        let session = entry.map_err(err(IoOp::List, &root))?.file_name().to_string_lossy().into_owned();
        settle_files(data, &session, io, blobs, hook)?;
        if pending_unlaned(data, &session)? == Pending::Swapped {
            sessions.push(session);
        }
    }
    sessions.sort();
    Ok(sessions)
}

/// The second part of a start's recovery for one session [`recover`] returned: steps 6-8.
pub fn finish<L: WriteLane>(_lane: &InLane<L>, data: &Path, session: &str, index: IndexStep<'_>) -> Result<(), RewriteError> {
    finish_with(data, session, index, &mut |_| Ok(()))
}

#[cfg(test)]
pub(crate) fn plan_with_for_test(
    data: &Path,
    session: &str,
    io: &dyn WriterIo,
    blobs: &BlobStore,
    replace: &mut dyn FnMut(&Record) -> Option<Record>,
) -> Result<bool, RewriteError> {
    plan_with(data, session, io, blobs, replace, &mut |_| Ok(()))
}

#[cfg(test)]
pub(crate) fn plan_with_intent_hook_for_test(
    data: &Path,
    session: &str,
    io: &dyn WriterIo,
    blobs: &BlobStore,
    replace: &mut dyn FnMut(&Record) -> Option<Record>,
    on_intent: &mut dyn FnMut(),
) -> Result<bool, RewriteError> {
    plan_with(data, session, io, blobs, replace, &mut |step| {
        if step == Step::Intent {
            on_intent();
        }
        Ok(())
    })
}

#[cfg(test)]
#[path = "log_rewrite_tests.rs"]
mod tests;
