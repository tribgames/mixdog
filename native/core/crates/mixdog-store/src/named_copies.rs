//! A copy of a picture under a name of its own ([`BlobStore::copies_dir`]) takes no room of its own where the disk can share its
//! bytes with the blob, and whatever writes to its path leaves the blob whole:
//! - Windows: the copy is another name of the blob's file, and nobody may write to that file any more: an entry of its access
//!   list denies it. The read-only flag would not do: `Set-Content -Force`, `Copy-Item -Force`, `xcopy /R` and robocopy clear it
//!   and write into the shared bytes. A program that replaces the file, deletes or renames it does so to the one name.
//! - macOS, and Linux where the file system can (btrfs, XFS): a clone, a file of its own that takes room as it is changed.
//! - elsewhere the bytes are written a second time, as they are of any file that is no picture: a document is worked in where it is.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "copies are made only in lane jobs (lane proof arguments)")]

use std::io;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::SystemTime;

use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;
use mixdog_rt::time::Instant;

use crate::blobs::BlobError;
use crate::blobs::BlobStore;
use crate::blobs::digest_of;
use crate::blobs::digest_of_reference;
use crate::blobs::is_leftover;
use crate::fsio::Access;
use crate::fsio::IoLane;
use crate::fsio::IoOp;
use crate::fsio::err;
use crate::schema::bounded::Digest;

/// One changed later than this may still be written to.
const SETTLED: Duration = Duration::from_secs(60 * 60);

/// What [`BlobStore::share_copies`] did in a turn.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Shared {
    pub copies: u64,
    pub bytes: u64,
    /// The disk shares no bytes.
    pub unsupported: bool,
}

/// Whether a file that starts with `bytes` is a picture. Their formats pack their bytes themselves.
pub(crate) fn is_picture(bytes: &[u8]) -> bool {
    matches!(bytes, [0x89, b'P', b'N', b'G', ..] | [0xff, 0xd8, 0xff, ..] | [b'G', b'I', b'F', b'8', ..])
        || (bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP".as_slice()))
}

/// Makes `to`, which must not exist, a file with the bytes of `blob` that takes no room for them.
#[cfg(windows)]
fn share_bytes(blob: &Path, to: &Path) -> io::Result<()> {
    mixdog_statefile::unlaned::refuse_writes(blob)?;
    match std::fs::OpenOptions::new().write(true).open(blob) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => std::fs::hard_link(blob, to),
        // A file system that keeps no access lists, or a server that does not go by them.
        Ok(_) => Err(io::ErrorKind::Unsupported.into()),
        Err(error) => Err(error),
    }
}

#[cfg(target_os = "macos")]
fn share_bytes(blob: &Path, to: &Path) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;
    let c = |path: &Path| std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other);
    let (blob, to) = (c(blob)?, c(to)?);
    // SAFETY: both are NUL-terminated strings that outlive the call.
    if unsafe { libc::clonefile(blob.as_ptr(), to.as_ptr(), 0) } == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

#[cfg(target_os = "linux")]
fn share_bytes(blob: &Path, to: &Path) -> io::Result<()> {
    use std::os::fd::AsRawFd;
    let from = std::fs::File::open(blob)?;
    let made = std::fs::OpenOptions::new().write(true).create_new(true).open(to)?;
    // SAFETY: both descriptors are open for the call, which takes no pointer.
    if unsafe { libc::ioctl(made.as_raw_fd(), libc::FICLONE as _, from.as_raw_fd()) } == 0 {
        return crate::fsio::flush(&made);
    }
    let error = io::Error::last_os_error();
    let _ = std::fs::remove_file(to);
    Err(error)
}

/// Whether `error` says that this disk never shares bytes, not that it did not this time.
pub(crate) fn is_unsupported(error: &io::Error) -> bool {
    #[cfg(unix)]
    let of_disk = matches!(error.raw_os_error(), Some(libc::ENOTSUP | libc::EXDEV | libc::ENOTTY | libc::EINVAL | libc::ENOSYS));
    #[cfg(windows)]
    let of_disk = {
        use windows_sys::Win32::Foundation as win;
        matches!(error.raw_os_error().map(|code| code as u32), Some(win::ERROR_INVALID_FUNCTION | win::ERROR_NOT_SUPPORTED | win::ERROR_NOT_SAME_DEVICE))
    };
    of_disk || error.kind() == io::ErrorKind::Unsupported
}

/// Whether two files have their bytes in one place: asked of the disk, since a copy that was moved or put back from a backup looks
/// like the one it was, down to its times.
fn is_shared(blob: &Path, copy: &Path) -> bool {
    let at = |path: &Path| std::fs::File::open(path).ok().and_then(|file| place_of(&file));
    at(blob).is_some_and(|place| at(copy) == Some(place))
}

/// The volume of the file and its number there.
#[cfg(windows)]
fn place_of(file: &std::fs::File) -> Option<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION;
    use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle;
    let mut told = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is open for the call, and `told` is a plain out struct.
    let read = unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut told) };
    (read != 0).then(|| (u64::from(told.dwVolumeSerialNumber), u64::from(told.nFileIndexHigh) << 32 | u64::from(told.nFileIndexLow)))
}

/// Where the first byte lies on the disk.
#[cfg(target_os = "macos")]
fn place_of(file: &std::fs::File) -> Option<(u64, u64)> {
    use std::os::fd::AsRawFd;
    let mut told = libc::log2phys { l2p_flags: 0, l2p_contigbytes: 1, l2p_devoffset: 0 };
    // SAFETY: the descriptor is open for the call, and `told` is the struct it takes and fills.
    let read = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_LOG2PHYS_EXT, &mut told) };
    let at = told.l2p_devoffset;
    (read != -1).then(|| Some((0, u64::try_from(at).ok()?)))?
}

/// Where the first extent lies on the disk (`FS_IOC_FIEMAP`).
#[cfg(target_os = "linux")]
fn place_of(file: &std::fs::File) -> Option<(u64, u64)> {
    use std::os::fd::AsRawFd;
    #[repr(C)]
    #[derive(Default)]
    struct Map {
        start: u64,
        length: u64,
        flags: u32,
        mapped: u32,
        room: u32,
        reserved: u32,
        logical: u64,
        physical: u64,
        extent: u64,
        reserved_wide: [u64; 2],
        extent_flags: u32,
        reserved_more: [u32; 3],
    }
    const FS_IOC_FIEMAP: u32 = 0xc020_660b;
    const SYNC: u32 = 1;
    /// `UNKNOWN`, `DELALLOC` and `DATA_INLINE`: it says no place.
    const NOWHERE: u32 = 0x2 | 0x4 | 0x200;
    let mut told = Map { length: 1, flags: SYNC, room: 1, ..Map::default() };
    // SAFETY: the descriptor is open for the call, and `told` is the struct it takes, with room for the one extent asked for.
    let read = unsafe { libc::ioctl(file.as_raw_fd(), FS_IOC_FIEMAP as _, &mut told) };
    (read == 0 && told.mapped == 1 && told.extent_flags & NOWHERE == 0).then_some((0, told.physical))
}

impl BlobStore {
    /// Makes `target` a copy of blob `digest`: durable when this returns. A file that is there, or comes meanwhile, stays.
    pub fn name_copy<L: IoLane>(&self, lane: &InLane<L>, digest: &Digest, target: &Path) -> Result<(), BlobError> {
        let bytes = self.read(lane, digest)?;
        let (folder, tmp) = (crate::fsio::parent(target), crate::fsio::tmp_path(target));
        crate::fsio::create_dir_durable(folder)?;
        let put = || {
            if !is_picture(&bytes) || share_bytes(&self.path(digest), &tmp).is_err() {
                let mut file = crate::fsio::create_new_file(&tmp, Access::Inherit).map_err(|error| error.source)?;
                file.write_all(&bytes)?;
                crate::fsio::flush(&file)?;
            }
            match std::fs::hard_link(&tmp, target) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
                linked => linked,
            }
        };
        let put = put();
        let _ = std::fs::remove_file(&tmp);
        put.map_err(err(IoOp::Write, target))?;
        Ok(crate::fsio::sync_dir(folder)?)
    }

    /// Lets the copies of `references` share the bytes of their blobs, taking off it what was looked at `until` then. One a person
    /// changed keeps its bytes, and so does a picture whose blob is not whole. A stop at any point leaves each copy whole.
    pub fn share_copies(&self, lane: &InLane<MaintenanceIo>, references: &mut Vec<String>, until: Instant) -> Shared {
        let mut shared = Shared::default();
        while Instant::now() < until && !shared.unsupported {
            let Some(reference) = references.pop() else { break };
            mixdog_rt::job_progress();
            let (Some(digest), Some(copies)) = (digest_of_reference(&reference), self.copies_of(lane, &reference)) else { continue };
            for name in mixdog_statefile::list_dir(lane, &copies.folder).unwrap_or_default().iter().filter(|name| is_leftover(name)) {
                let path = copies.folder.join(name);
                if std::fs::symlink_metadata(&path).and_then(|meta| meta.modified()).is_ok_and(is_settled) {
                    let _ = std::fs::remove_file(path);
                }
            }
            for (name, bytes, changed) in copies.files.iter().filter(|(.., changed)| is_settled(*changed)) {
                let path = copies.folder.join(name);
                if is_shared(&self.path(&digest), &path) {
                    continue;
                }
                match self.share_copy(lane, &digest, &path, *changed) {
                    Ok(true) => {
                        shared.copies += 1;
                        shared.bytes += bytes;
                    }
                    Err(error) if is_unsupported(&error) => shared.unsupported = true,
                    // One that cannot be looked at now is of the next round.
                    Ok(false) | Err(_) => {}
                }
            }
        }
        shared
    }

    /// `false` for a copy that is no picture, not what was attached, or no longer what it was when it `changed` last.
    fn share_copy(&self, lane: &InLane<MaintenanceIo>, digest: &Digest, path: &Path, changed: SystemTime) -> io::Result<bool> {
        let bytes = std::fs::read(path)?;
        if !is_picture(&bytes) || digest_of(&bytes) != *digest || self.verify(lane, digest).is_err() {
            return Ok(false);
        }
        let tmp = crate::fsio::tmp_path(path);
        let shared = share_bytes(&self.path(digest), &tmp).and_then(|()| {
            let now = std::fs::symlink_metadata(path)?;
            if now.len() != bytes.len() as u64 || now.modified()? != changed {
                return Ok(false);
            }
            crate::fsio::rename_replace(&tmp, path).map(|()| true).map_err(|error| error.source)
        });
        let _ = std::fs::remove_file(&tmp);
        shared
    }

    /// Where it is written when all copies were last looked at.
    pub fn shared_mark(&self) -> PathBuf {
        self.copies_dir().with_file_name("shared")
    }
}

fn is_settled(changed: SystemTime) -> bool {
    mixdog_rt::wall_clock!().duration_since(changed).is_ok_and(|since| since >= SETTLED)
}

#[cfg(test)]
#[path = "named_copies_tests.rs"]
mod tests;
