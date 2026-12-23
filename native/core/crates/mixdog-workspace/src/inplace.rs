#![allow(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "blocking file bodies run only as lane jobs (lanes::run_fallible); the service never calls them on an async thread"
)]
//! In-place rewrite of an open file. The file is opened once, compared,
//! rewritten and flushed through that one handle, so it keeps its identity
//! (file id, hard links, ACLs, attributes) and a symlink is written through to
//! its target. Never creates a file. Not atomic: a crash mid-write is covered
//! by the recovery journal, an in-process failure by [`rewrite_or_restore`].

use std::fs::File;
use std::fs::OpenOptions;
use std::io;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;

use crate::error::Reason;
use crate::error::WsError;
use crate::error::WsResult;
use crate::ident::FileId;
use crate::ident::file_id;
use crate::ident::path_id;
use crate::nodeerr::AtPath;
use crate::pathguard::canonical;
use crate::pathguard::is_within;

/// A file opened read-write for an in-place save.
pub struct Opened {
    pub file: File,
    pub id: FileId,
    pub path: PathBuf,
}

/// Opens `path` read-write (never creating or truncating) and proves from the
/// open file that it is a regular file whose real location is inside `root`.
/// A path swapped for a link between resolving and opening reaches nothing.
pub fn open_authorized_rw(path: &Path, root: &Path) -> WsResult<Opened> {
    let file = OpenOptions::new().read(true).write(true).open(path).at("open", path)?;
    let id = verify_opened(&file, path, root)?;
    Ok(Opened { file, id, path: path.to_path_buf() })
}

/// The read-only form of [`open_authorized_rw`].
pub fn open_authorized_ro(path: &Path, root: &Path) -> WsResult<Opened> {
    let file = open_read(path).at("open", path)?;
    let id = verify_opened(&file, path, root)?;
    Ok(Opened { file, id, path: path.to_path_buf() })
}

/// Node's `fs.open` opens a folder on Windows (libuv passes `FILE_FLAG_BACKUP_SEMANTICS`), so a folder reaches the is-it-a-file check
/// and fails there with its own sentence instead of the OS refusing the open.
fn open_read(path: &Path) -> io::Result<File> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).custom_flags(0x0200_0000).open(path)
    }
    // Non-blocking, as the desktop's opened-file check opened it (`O_RDONLY | O_NONBLOCK`): a FIFO swapped in for the file
    // must not hold the open; a regular file reads the same either way.
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK).open(path)
    }
    #[cfg(not(any(windows, unix)))]
    {
        File::open(path)
    }
}

fn verify_opened(file: &File, path: &Path, root: &Path) -> WsResult<FileId> {
    if !file.metadata().at("fstat", path)?.is_file() {
        return Err(WsError::plain("The preview target is not a file."));
    }
    let id = file_id(file)?;
    let real = canonical(path).map_err(|_| WsError::plain("The file changed while it was opened."))?;
    let root = canonical(root)?;
    if !is_within(&root, &real) {
        return Err(WsError::coded("MIXDOG_LOCAL_ACCESS_DENIED", "The file resolves outside the project."));
    }
    if path_id(&real).ok() != Some(id) {
        return Err(WsError::plain("The file changed while it was opened."));
    }
    Ok(id)
}

pub(crate) fn read_all(file: &mut (impl Read + Seek)) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// What a save asks of the open file it rewrites.
pub(crate) trait Rewritable: Read + Write + Seek {
    fn set_len(&mut self, len: u64) -> io::Result<()>;
    fn sync_data(&mut self) -> io::Result<()>;
    /// The free bytes and the block size of a disk where writing over old bytes can take new space; `None` where it takes none.
    fn overwrite_room(&self) -> Option<(u64, u64)>;
}

impl Rewritable for File {
    fn set_len(&mut self, len: u64) -> io::Result<()> {
        File::set_len(self, len)
    }

    fn sync_data(&mut self) -> io::Result<()> {
        File::sync_data(self)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[allow(unsafe_code, clippy::unnecessary_cast, reason = "one read-only system call, whose fields have other types on other systems")]
    fn overwrite_room(&self) -> Option<(u64, u64)> {
        use std::os::fd::AsRawFd;
        // SAFETY: `statfs` is plain data, and the call fills it for a descriptor this file keeps open.
        let disk = unsafe {
            let mut disk: libc::statfs = std::mem::zeroed();
            if libc::fstatfs(self.as_raw_fd(), &mut disk) != 0 {
                return None;
            }
            disk
        };
        // btrfs, bcachefs, XFS (reflinks) and ZFS.
        #[cfg(target_os = "linux")]
        let copies = matches!(disk.f_type as u32, 0x9123_683E | 0xCA45_1A4E | 0x5846_5342 | 0x2FC1_2FC1);
        #[cfg(target_os = "macos")]
        let copies = disk.f_fstypename.iter().map(|unit| *unit as u8).take_while(|byte| *byte != 0).eq(*b"apfs");
        let block = disk.f_bsize as u64;
        copies.then(|| ((disk.f_bavail as u64).saturating_mul(block), block))
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn overwrite_room(&self) -> Option<(u64, u64)> {
        None
    }
}

/// What the system answers a write a full disk has no room for.
fn disk_full() -> io::Error {
    #[cfg(unix)]
    return io::Error::from_raw_os_error(libc::ENOSPC);
    #[cfg(not(unix))]
    io::ErrorKind::StorageFull.into()
}

/// Filesystems that refuse to flush (network and cloud-sync drives) keep a
/// best-effort save; any other flush error fails it.
fn flush_tolerated(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::Unsupported || matches!(error.raw_os_error(), Some(1 | 22 | 95 | 45))
}

fn flush(file: &mut impl Rewritable) -> io::Result<()> {
    match file.sync_data() {
        Err(error) if !flush_tolerated(&error) => Err(error),
        _ => Ok(()),
    }
}

/// Refuses, before a byte is written, edits of `files` files that a copy-on-write disk may have no room to undo: a snapshot
/// keeps every old block, so the new bytes take new space and so do the old ones when they are put back. `bytes` is both
/// together. Not covered: another program taking the space during the save, a quota below the disk's free space, and Windows
/// (ReFS clones, NTFS compression), where the check does not run.
pub(crate) fn require_undo_room(file: &impl Rewritable, bytes: usize, files: usize) -> io::Result<()> {
    match file.overwrite_room() {
        // Each of the two writes can begin and end inside a block.
        Some((free, block)) if free < (bytes as u64).saturating_add(block.saturating_mul(2 * files as u64)) => Err(disk_full()),
        _ => Ok(()),
    }
}

/// Writes `bytes` over `original`, the file's content. On a failure the file may hold parts of both: [`restore`] undoes it.
pub(crate) fn rewrite(file: &mut impl Rewritable, bytes: &[u8], original: &[u8]) -> io::Result<()> {
    let shared = bytes.len().min(original.len());
    // The part past the old end alone needs space on most disks: a full one refuses it while every old byte still stands.
    if bytes.len() > shared {
        file.seek(SeekFrom::Start(shared as u64))?;
        file.write_all(&bytes[shared..])?;
    }
    file.seek(SeekFrom::Start(0))?;
    file.write_all(&bytes[..shared])?;
    if original.len() > shared {
        // A network drive can report a full disk only here; the old tail gives up its space after that.
        flush(file)?;
    }
    file.set_len(bytes.len() as u64)?;
    flush(file)
}

/// Puts `original` back after a failed [`rewrite`]. The space the edit took is given back first, and only the parts that
/// differ are written: on a full disk an untouched file needs no write.
pub(crate) fn restore(file: &mut impl Rewritable, original: &[u8]) -> io::Result<()> {
    const PART: usize = 64 * 1024;
    file.set_len(original.len() as u64)?;
    // A file that cannot be read is written back whole.
    let current = read_all(file).unwrap_or_default();
    for (index, part) in original.chunks(PART).enumerate() {
        let at = index * PART;
        if current.get(at..at + part.len()) != Some(part) {
            file.seek(SeekFrom::Start(at as u64))?;
            file.write_all(part)?;
        }
    }
    flush(file)
}

/// [`rewrite`], undone on failure through the same handle.
pub(crate) fn rewrite_or_restore(file: &mut impl Rewritable, bytes: &[u8], original: &[u8]) -> WsResult<()> {
    require_undo_room(file, bytes.len() + original.len(), 1)?;
    match rewrite(file, bytes, original) {
        Ok(()) => Ok(()),
        Err(error) => match restore(file, original) {
            Ok(()) => Err(error.into()),
            Err(_) => Err(WsError::new(Reason::Io, format!("Save failed: {error}. The original could not be restored."))),
        },
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A file on a disk with `free` bytes left, whose operation number `fails_at` is refused once.
    pub(crate) struct SmallDisk {
        pub(crate) file: File,
        pub(crate) free: u64,
        /// Every byte written takes new space, as on a disk whose snapshot keeps the old blocks.
        pub(crate) copies: bool,
        pub(crate) fails_at: usize,
        pub(crate) operation: usize,
        pub(crate) old_len: u64,
        /// An old byte was written over before the disk was found full.
        pub(crate) found_full_too_late: bool,
        pub(crate) overwrote: bool,
    }

    impl SmallDisk {
        pub(crate) fn new(old: &[u8]) -> Self {
            let mut file = tempfile::tempfile().unwrap();
            file.write_all(old).unwrap();
            Self { file, free: u64::MAX, copies: false, fails_at: 0, operation: 0, old_len: old.len() as u64, found_full_too_late: false, overwrote: false }
        }

        fn step(&mut self) -> io::Result<()> {
            self.operation += 1;
            if self.operation == self.fails_at { Err(disk_full()) } else { Ok(()) }
        }

        pub(crate) fn holds(&mut self) -> Vec<u8> {
            read_all(&mut self.file).unwrap()
        }
    }

    impl Read for SmallDisk {
        fn read(&mut self, into: &mut [u8]) -> io::Result<usize> {
            self.file.read(into)
        }
    }

    impl Seek for SmallDisk {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.file.seek(to)
        }
    }

    impl Write for SmallDisk {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.step()?;
            let at = self.file.stream_position()?;
            let owned = if self.copies { 0 } else { (self.file.metadata()?.len() - at).min(bytes.len() as u64) };
            let fits = owned + self.free.min(bytes.len() as u64 - owned);
            if fits == 0 {
                self.found_full_too_late |= self.overwrote;
                return Err(disk_full());
            }
            self.free -= fits - owned;
            self.overwrote |= at < self.old_len;
            self.file.write(&bytes[..fits as usize])
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    impl Rewritable for SmallDisk {
        fn set_len(&mut self, len: u64) -> io::Result<()> {
            self.step()?;
            self.free = self.free.saturating_add(self.file.metadata()?.len().saturating_sub(len));
            self.file.set_len(len)
        }

        fn sync_data(&mut self) -> io::Result<()> {
            self.step()
        }

        fn overwrite_room(&self) -> Option<(u64, u64)> {
            self.copies.then_some((self.free, 1))
        }
    }

    /// A file that grows, one that keeps its size, one that shrinks, one that was empty and one that is emptied.
    fn edits() -> [(Vec<u8>, Vec<u8>); 5] {
        let (short, other, long) = (vec![b'a'; 40], vec![b'b'; 40], vec![b'c'; 100]);
        [(short.clone(), long.clone()), (short.clone(), other), (long.clone(), short), (Vec::new(), long.clone()), (long, Vec::new())]
    }

    #[test]
    fn a_save_the_disk_has_no_room_for_is_refused_before_an_old_byte_is_touched() {
        for (old, new) in edits() {
            for copies in [false, true] {
                for free in 0..=(old.len() + new.len() + 4) as u64 {
                    let mut disk = SmallDisk { free, copies, ..SmallDisk::new(&old) };
                    let saved = rewrite_or_restore(&mut disk, &new, &old);
                    let case = format!("{} to {} bytes, {free} free, copies: {copies}", old.len(), new.len());
                    let had_room = free >= if copies { (old.len() + new.len() + 2) as u64 } else { new.len().saturating_sub(old.len()) as u64 };
                    assert_eq!(saved.is_ok(), had_room, "{case}");
                    assert!(disk.holds() == if had_room { &new[..] } else { &old[..] }, "{case}: the file holds {:?}", String::from_utf8_lossy(&disk.holds()));
                    assert!(!disk.found_full_too_late, "{case}");
                    if let Err(error) = saved {
                        assert_eq!(error.message, disk_full().to_string(), "{case}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_save_that_fails_at_any_step_leaves_the_old_text_and_says_why() {
        for (old, new) in edits() {
            let steps = {
                let mut disk = SmallDisk::new(&old);
                rewrite_or_restore(&mut disk, &new, &old).unwrap();
                assert!(disk.holds() == new);
                disk.operation
            };
            for fails_at in 1..=steps {
                let mut disk = SmallDisk { fails_at, ..SmallDisk::new(&old) };
                let error = rewrite_or_restore(&mut disk, &new, &old).unwrap_err();
                let case = format!("{} to {} bytes, step {fails_at} of {steps}", old.len(), new.len());
                assert_eq!(error.message, disk_full().to_string(), "{case}");
                assert!(disk.holds() == old, "{case}: the file holds {:?}", String::from_utf8_lossy(&disk.holds()));
            }
        }
    }
}
