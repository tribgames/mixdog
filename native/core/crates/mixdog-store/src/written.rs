//! Which blobs a session's log wrote: the proof without which none goes ([`crate::blob_gc`]). A file of a digest (64 hex) a line
//! for each blob that was not there until a log put it.
//!
//! The proof holds while every core that stores into the folder marks what is given ([`crate::blobs::BlobStore::put`]). An older
//! core does not, and leaves no trace of a file it found stored already. So the file has a name each of them deletes when it
//! starts ([`WRITTEN_BLOBS_PATH`]), and what was written until then counts as given from there on.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "written by the log writers and the collector, which run in lane jobs")]

use std::collections::HashSet;
use std::fs::File;
use std::io;
use std::io::Read;
use std::io::Seek;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use crate::blob_gc::Key;
use crate::blob_gc::encode_hex_32;
use crate::blob_gc::parse_hex_32;
use crate::fsio;
use crate::schema::migration::WRITTEN_BLOBS_PATH;

/// A data folder whose file goes on.
struct Open {
    data: PathBuf,
    /// Another number once the file was taken away and a new one begun: what was read of the old one proves nothing then.
    began: u64,
}

/// The data folders whose file goes on. Held while a line is added and while a file takes the place of another; every log that
/// writes a blob waits for it, so not while a file is read whole or synced. One process has one data folder.
static OPEN: Mutex<Vec<Open>> = Mutex::new(Vec::new());

fn open() -> MutexGuard<'static, Vec<Open>> {
    OPEN.lock().unwrap_or_else(PoisonError::into_inner)
}

fn began(open: &[Open], data: &Path) -> Option<u64> {
    open.iter().find(|known| known.data == data).map(|known| known.began)
}

/// Goes on with the file of `data`, or begins one. Without it nothing is proven, and no blob goes.
pub(crate) fn begin(data: &Path) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let mut open = open();
    let file = data.join(WRITTEN_BLOBS_PATH);
    let there = file.is_file();
    if there && began(&open, data).is_some() {
        return;
    }
    open.retain(|known| known.data != data);
    if there || fsio::publish_file_unlaned(&file, b"").is_ok() {
        open.push(Open { data: data.to_path_buf(), began: NEXT.fetch_add(1, Ordering::Relaxed) });
    }
}

/// A session's log put blob `digest`, which was not there before. One not noted stays when nothing names it any more.
pub(crate) fn note(data: &Path, digest: &str) {
    let open = open();
    if began(&open, data).is_some()
        && let Ok(mut file) = std::fs::OpenOptions::new().append(true).open(data.join(WRITTEN_BLOBS_PATH))
    {
        let _ = file.write_all(format!("{digest}\n").as_bytes());
    }
}

/// The blobs of `data` a session's log is proven to have written.
pub(crate) fn read(data: &Path) -> HashSet<Key> {
    lines(data).and_then(|(_, bytes)| bytes.ok()).map(|bytes| keys(&bytes)).unwrap_or_default()
}

/// The file of `data` as it stands, and when it began; `None` where none goes on. Lines are only added to it, so its length alone
/// is taken under the lock.
fn lines(data: &Path) -> Option<(u64, io::Result<Vec<u8>>)> {
    let (began, file) = {
        let open = open();
        let began = began(&open, data)?;
        (began, File::open(data.join(WRITTEN_BLOBS_PATH)).and_then(|file| Ok((file.metadata()?.len(), file))))
    };
    let read = file.and_then(|(len, file)| {
        let mut bytes = Vec::new();
        file.take(len).read_to_end(&mut bytes)?;
        Ok(bytes)
    });
    Some((began, read))
}

fn keys(bytes: &[u8]) -> HashSet<Key> {
    bytes.split(|b| *b == b'\n').filter_map(|line| parse_hex_32(std::str::from_utf8(line).ok()?)).collect()
}

/// Takes `spent` off the file: those that are gone, which somebody else may store from now on, and those that stay for good.
pub(crate) fn forget(data: &Path, spent: &HashSet<Key>) {
    forget_with(data, spent, || {});
}

/// [`forget`]; `prepared` runs once the new file is on disk beside the old one, before it takes its place.
fn forget_with(data: &Path, spent: &HashSet<Key>, prepared: impl FnOnce()) {
    if spent.is_empty() {
        return;
    }
    let Some((from, bytes)) = lines(data) else { return };
    let tmp = fsio::tmp_path(&data.join(WRITTEN_BLOBS_PATH));
    if bytes.and_then(|bytes| cut(data, from, &bytes, spent, &tmp, prepared)).is_ok() {
        return;
    }
    let _ = std::fs::remove_file(&tmp);
    let mut open = open();
    // The file of another beginning never held these lines.
    if began(&open, data) == Some(from) {
        void(data, &mut open);
    }
}

/// Puts `bytes`, the file of `data` that began at `from`, in its place again without `spent`, through `tmp`.
fn cut(data: &Path, from: u64, bytes: &[u8], spent: &HashSet<Key>, tmp: &Path, prepared: impl FnOnce()) -> io::Result<()> {
    let path = data.join(WRITTEN_BLOBS_PATH);
    let left: String = keys(bytes).iter().filter(|key| !spent.contains(*key)).map(|key| encode_hex_32(key) + "\n").collect();
    let mut file = fsio::create_new_file(tmp, fsio::Access::Inherit).map_err(io::Error::other)?;
    file.write_all(left.as_bytes())?;
    fsio::sync_file(&file, tmp).map_err(io::Error::other)?;
    prepared();
    {
        let open = open();
        if began(&open, data) != Some(from) {
            return Err(io::Error::other("the file was taken away"));
        }
        // What was noted since `bytes` were read. As little synced as any line is: one lost to a crash keeps its blob.
        let mut old = File::open(&path)?;
        old.seek(io::SeekFrom::Start(bytes.len() as u64))?;
        io::copy(&mut old, &mut file)?;
        drop((old, file));
        fsio::rename_replace(tmp, &path).map_err(io::Error::other)?;
    }
    fsio::sync_rename_parents(tmp, &path).map_err(io::Error::other)
}

/// Nothing is proven of `data` any more: a given file could not be marked.
pub(crate) fn distrust(data: &Path) {
    void(data, &mut open());
}

fn void(data: &Path, open: &mut Vec<Open>) {
    open.retain(|known| known.data != data);
    let _ = std::fs::remove_file(data.join(WRITTEN_BLOBS_PATH));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(noted: &[Key]) -> tempfile::TempDir {
        let data = tempfile::tempdir().unwrap();
        begin(data.path());
        noted.iter().for_each(|key| note(data.path(), &encode_hex_32(key)));
        data
    }

    fn leftovers(data: &Path) -> usize {
        std::fs::read_dir(data.join(WRITTEN_BLOBS_PATH).parent().unwrap()).unwrap().count()
    }

    /// A blob is noted while the collector's new file goes to disk, and its line is in that file, also one the collector took off.
    #[test]
    fn a_blob_is_noted_while_the_file_is_cut() {
        let (gone, kept, new) = ([1; 32], [2; 32], [3; 32]);
        let data = folder(&[gone, kept]);
        forget_with(data.path(), &HashSet::from([gone]), || note(data.path(), &encode_hex_32(&new)));
        assert_eq!(read(data.path()), HashSet::from([kept, new]));
        forget_with(data.path(), &HashSet::from([new]), || note(data.path(), &encode_hex_32(&new)));
        assert_eq!(read(data.path()), HashSet::from([kept, new]), "it was written anew");
        assert_eq!(leftovers(data.path()), 1);
    }

    /// What was proven before a given file could not be marked does not come back with the collector's new file.
    #[test]
    fn a_file_taken_away_while_it_is_cut_stays_away() {
        let (gone, kept, new) = ([1; 32], [2; 32], [3; 32]);
        let data = folder(&[gone, kept]);
        forget_with(data.path(), &HashSet::from([gone]), || distrust(data.path()));
        assert!(read(data.path()).is_empty() && leftovers(data.path()) == 0);
        let data = folder(&[gone, kept]);
        forget_with(data.path(), &HashSet::from([gone]), || {
            distrust(data.path());
            begin(data.path());
            note(data.path(), &encode_hex_32(&new));
        });
        assert_eq!(read(data.path()), HashSet::from([new]));
        assert_eq!(leftovers(data.path()), 1);
    }
}
