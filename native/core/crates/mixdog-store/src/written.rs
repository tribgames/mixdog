//! Which blobs a session's log wrote: the proof without which none goes ([`crate::blob_gc`]). A file of a digest (64 hex) a line
//! for each blob that was not there until a log put it.
//!
//! The proof holds while every core that stores into the folder marks what is given ([`crate::blobs::BlobStore::put`]). An older
//! core does not, and leaves no trace of a file it found stored already. So the file has a name each of them deletes when it
//! starts ([`WRITTEN_BLOBS_PATH`]), and what was written until then counts as given from there on.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "written by the log writers and the collector, which run in lane jobs")]

use std::collections::HashSet;
use std::io;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;

use crate::blob_gc::Key;
use crate::blob_gc::encode_hex_32;
use crate::blob_gc::parse_hex_32;
use crate::schema::migration::WRITTEN_BLOBS_PATH;

/// The data folders whose file goes on. Held while a file is written.
static OPEN: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

fn open() -> MutexGuard<'static, Vec<PathBuf>> {
    OPEN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Goes on with the file of `data`, or begins one. Without it nothing is proven, and no blob goes.
pub(crate) fn begin(data: &Path) {
    let mut open = open();
    open.retain(|known| known != data);
    let file = data.join(WRITTEN_BLOBS_PATH);
    if file.is_file() || crate::fsio::publish_file_unlaned(&file, b"").is_ok() {
        open.push(data.to_path_buf());
    }
}

/// A session's log put blob `digest`, which was not there before. One not noted stays when nothing names it any more.
pub(crate) fn note(data: &Path, digest: &str) {
    let open = open();
    if open.iter().any(|known| known == data)
        && let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(data.join(WRITTEN_BLOBS_PATH))
    {
        let _ = file.write_all(format!("{digest}\n").as_bytes());
    }
}

/// The blobs of `data` a session's log is proven to have written.
pub(crate) fn read(data: &Path) -> HashSet<Key> {
    let open = open();
    if !open.iter().any(|known| known == data) {
        return HashSet::new();
    }
    std::fs::read(data.join(WRITTEN_BLOBS_PATH)).map(|bytes| keys(&bytes)).unwrap_or_default()
}

fn keys(bytes: &[u8]) -> HashSet<Key> {
    bytes.split(|b| *b == b'\n').filter_map(|line| parse_hex_32(std::str::from_utf8(line).ok()?)).collect()
}

/// Takes `spent` off the file: those that are gone, which somebody else may store from now on, and those that stay for good.
pub(crate) fn forget(data: &Path, spent: &HashSet<Key>) {
    let mut open = open();
    if spent.is_empty() || !open.iter().any(|known| known == data) {
        return;
    }
    let path = data.join(WRITTEN_BLOBS_PATH);
    let cut = std::fs::read(&path).and_then(|bytes| {
        let left: String = keys(&bytes).iter().filter(|key| !spent.contains(*key)).map(|key| encode_hex_32(key) + "\n").collect();
        crate::fsio::publish_file_unlaned(&path, left.as_bytes()).map_err(io::Error::other)
    });
    if cut.is_err() {
        void(data, &mut open);
    }
}

/// Nothing is proven of `data` any more: a given file could not be marked.
pub(crate) fn distrust(data: &Path) {
    void(data, &mut open());
}

fn void(data: &Path, open: &mut Vec<PathBuf>) {
    open.retain(|known| known != data);
    let _ = std::fs::remove_file(data.join(WRITTEN_BLOBS_PATH));
}
