//! Durable per-session handoff markers for automatic checkpoint cleanup after physical purge.
//!
//! Each marker lives outside `index/store.sqlite` under
//! `<data>/checkpoint-purges/<sha256(session_id)>` so it survives restarts, crash recovery, index
//! rebuilds, and retryable `TurnReviewApi` errors, while keeping marker and temp filenames short
//! (86 bytes for `fsio::tmp_path`) even for 234+ byte session IDs.
//! Markers are written only when a session that carried `deleted: true` and
//! `autoDeleteCheckpoints` bound to its `log_id` is certified fork-free and enters physical purge.

use std::io;
use std::path::Path;
use std::path::PathBuf;

use mixdog_rt::InLane;
use sha2::Digest;
use sha2::Sha256;

use crate::fsio::IoError;
use crate::fsio::IoLane;
use crate::fsio::IoOp;
use crate::fsio::WriteLane;
use crate::fsio::err;
use crate::fsio::publish_file;
use crate::fsio::sync_dir;
use crate::schema::bounded::ID_MAX;
use crate::schema::bounded::SHA256_HEX_MAX;
use crate::summary::is_stored_session_id;

/// Directory under `<data>` holding one durable marker file per authorized purged session ID.
pub const CHECKPOINT_PURGES_DIR: &str = "checkpoint-purges";

const MARKER_PREFIX: &str = "mixdog-checkpoint-purge:v1:";
const MAX_MARKER_BYTES: usize = MARKER_PREFIX.len() + ID_MAX + 1;

fn dir(data: &Path) -> PathBuf {
    data.join(CHECKPOINT_PURGES_DIR)
}

fn is_valid_marker_id(session: &str) -> bool {
    is_stored_session_id(session) && session.len() <= ID_MAX
}

fn marker_file_name_for(session: &str) -> String {
    Sha256::digest(session.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn is_marker_file_name(name: &str) -> bool {
    name.len() == SHA256_HEX_MAX && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Fixed-length (64-byte) marker filename for `session` under [`CHECKPOINT_PURGES_DIR`].
#[cfg(any(test, feature = "test-support"))]
pub fn marker_file_name(session: &str) -> String {
    marker_file_name_for(session)
}

fn marker_body(session: &str) -> Vec<u8> {
    format!("{MARKER_PREFIX}{session}\n").into_bytes()
}

fn marker_path(data: &Path, session: &str) -> Result<PathBuf, IoError> {
    let root = dir(data);
    if !is_valid_marker_id(session) {
        return Err(IoError {
            op: IoOp::Open,
            path: root,
            source: io::Error::new(io::ErrorKind::InvalidInput, format!("invalid session id for checkpoint purge handoff: {session:?}")),
        });
    }
    Ok(root.join(marker_file_name_for(session)))
}

fn read_valid_marker<L: IoLane>(lane: &InLane<L>, path: &Path, expected_name: &str) -> Result<Option<String>, IoError> {
    let meta = match mixdog_fsio::symlink_metadata(lane, path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(err(IoOp::Read, path)(e)),
    };
    if !meta.is_file() || meta.len() > MAX_MARKER_BYTES as u64 {
        return Ok(None);
    }
    let bytes = match mixdog_fsio::read(lane, path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(err(IoOp::Read, path)(e)),
    };
    if bytes.len() > MAX_MARKER_BYTES {
        return Ok(None);
    }
    let Ok(text) = std::str::from_utf8(&bytes) else { return Ok(None) };
    let Some(session) = text.strip_prefix(MARKER_PREFIX).and_then(|rest| rest.strip_suffix('\n')) else {
        return Ok(None);
    };
    if !is_valid_marker_id(session) || marker_file_name_for(session) != expected_name {
        return Ok(None);
    }
    Ok(Some(session.to_owned()))
}

/// Atomically publishes the durable checkpoint-purge handoff marker for `session`.
pub fn record<L: WriteLane>(lane: &InLane<L>, data: &Path, session: &str) -> Result<(), IoError> {
    let path = marker_path(data, session)?;
    let body = marker_body(session);
    publish_file(lane, &path, &body)
}

/// Lists pending checkpoint-purge handoff session IDs whose marker body is intact and whose SHA-256
/// digest matches the filename, in deterministic sorted order. Corrupt, partial, oversized,
/// mismatched, temp, or non-regular entries never authorize cleanup.
pub fn list_pending<L: IoLane>(lane: &InLane<L>, data: &Path) -> Result<Vec<String>, IoError> {
    let root = dir(data);
    let entries = match mixdog_fsio::read_dir(lane, &root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(err(IoOp::List, &root)(e)),
    };
    let mut ids = Vec::new();
    for entry in entries {
        let entry = entry.map_err(err(IoOp::List, &root))?;
        let Ok(name) = entry.file_name().into_string() else { continue };
        if !is_marker_file_name(&name) {
            continue;
        }
        let path = entry.path();
        match entry.file_type(lane) {
            Ok(kind) if kind.is_file() => {
                if let Some(session) = read_valid_marker(lane, &path, &name)? {
                    ids.push(session);
                }
            }
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(err(IoOp::List, &path)(e)),
        }
    }
    ids.sort();
    Ok(ids)
}

/// Returns `Ok(true)` only when `<data>/sessions/<session>` is positively confirmed absent.
/// Non-`NotFound` metadata errors are returned as `Err` rather than assumed absent.
pub fn session_dir_absent<L: IoLane>(lane: &InLane<L>, data: &Path, session: &str) -> Result<bool, IoError> {
    if !is_valid_marker_id(session) {
        return Ok(false);
    }
    let session_dir = data.join("sessions").join(session);
    match mixdog_fsio::symlink_metadata(lane, &session_dir) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(err(IoOp::Read, &session_dir)(e)),
    }
}

/// Durably removes the handoff marker for `session` after checkpoint cleanup succeeded.
pub fn acknowledge<L: WriteLane>(lane: &InLane<L>, data: &Path, session: &str) -> Result<(), IoError> {
    let path = marker_path(data, session)?;
    match mixdog_fsio::remove_file(lane, &path) {
        Ok(()) => sync_dir(&dir(data)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(err(IoOp::Remove, &path)(e)),
    }
}
