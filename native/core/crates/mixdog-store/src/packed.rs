//! Files that are written once and only read from then on take less room by the compression NTFS gives a single file
//! (`compact /exe`, XPRESS by 16 KiB): whoever reads one, an older core and any program too, is handed its bytes as they were,
//! and one opened to be written is unpacked by the system first. Off on every other file system.
//!
//! Whether a file gets smaller is known only when it was read and packed whole. One that does not stays as it was, which nothing
//! on the disk tells: a list keeps it ([`NEVER`]), so that each file is tried once.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "files are packed only in lane jobs (lane proof arguments)")]

use std::collections::HashSet;
use std::io;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;

use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;
use mixdog_rt::time::Instant;
use sha2::Digest;
use sha2::Sha256;
use windows_sys::Win32::Foundation::ERROR_COMPRESSION_NOT_BENEFICIAL;
use windows_sys::Win32::Foundation::ERROR_INVALID_FUNCTION;
use windows_sys::Win32::Foundation::ERROR_NOT_SUPPORTED;

use crate::named_copies::is_picture;

/// One changed later than this may still be written to.
const SETTLED: Duration = Duration::from_secs(24 * 60 * 60);

/// The files that are not to be packed, below the data folder: a line for each, the first 8 bytes of the SHA-256 of its path in the
/// data folder (16 hex). One it names wrongly only stays as large as it is.
const NEVER: &str = "storage/never-packed";

/// What [`Round::turn`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Packed {
    pub files: u64,
    /// The bytes the disk has back.
    pub freed: u64,
    /// The disk packs no files.
    pub unsupported: bool,
}

/// A pass over all the files below some folders, in turns.
pub struct Round {
    data: PathBuf,
    paths: Vec<PathBuf>,
    /// What [`NEVER`] named when the pass began.
    known: HashSet<u64>,
    /// Those of them that are still there, and what came to them.
    never: HashSet<u64>,
}

impl Round {
    /// Over the files at and below `paths`, which are in the data folder `data`.
    pub fn begin(_lane: &InLane<MaintenanceIo>, data: &Path, paths: Vec<PathBuf>) -> Self {
        let listed = std::fs::read_to_string(data.join(NEVER)).unwrap_or_default();
        let known = listed.lines().filter(|line| line.len() == 16).filter_map(|line| u64::from_str_radix(line, 16).ok()).collect();
        Self { data: data.to_path_buf(), paths, known, never: HashSet::new() }
    }

    pub fn is_done(&self) -> bool {
        self.paths.is_empty()
    }

    /// Goes on until `until`, by one file at least. Pictures, what is packed already, what nobody may write to, and what changed
    /// within a day stay as they are, and so does one that cannot be packed now.
    pub fn turn(&mut self, _lane: &InLane<MaintenanceIo>, until: Instant) -> Packed {
        let mut packed = Packed::default();
        while let Some(path) = self.paths.pop() {
            mixdog_rt::job_progress();
            self.look_at(&path, &mut packed);
            if packed.unsupported || Instant::now() >= until {
                break;
            }
        }
        if self.is_done() {
            // What cannot be written down is tried again.
            let _ = self.keep_all();
        }
        packed
    }

    fn look_at(&mut self, path: &Path, packed: &mut Packed) {
        let Ok(meta) = std::fs::symlink_metadata(path) else { return };
        if meta.is_dir() {
            self.paths.extend(std::fs::read_dir(path).into_iter().flatten().filter_map(|entry| Some(entry.ok()?.path())));
            return;
        }
        if !meta.is_file() || !may_pack(&meta) {
            return;
        }
        let key = self.key_of(path);
        if self.known.contains(&key) {
            self.never.insert(key);
            return;
        }
        if !meta.modified().is_ok_and(is_settled) {
            return;
        }
        match pack(path) {
            Ok(Some(0)) => {}
            Ok(Some(freed)) => {
                packed.files += 1;
                packed.freed += freed;
            }
            Ok(None) => {
                self.never.insert(key);
                let _ = self.add(key);
            }
            Err(error) => packed.unsupported = error.kind() == io::ErrorKind::Unsupported,
        }
    }

    fn key_of(&self, path: &Path) -> u64 {
        let digest = Sha256::digest(path.strip_prefix(&self.data).unwrap_or(path).to_string_lossy().as_bytes());
        digest.iter().take(8).fold(0, |key, byte| key << 8 | u64::from(*byte))
    }

    /// Written down at once: a pass may be cut short.
    fn add(&self, key: u64) -> io::Result<()> {
        let list = self.data.join(NEVER);
        std::fs::create_dir_all(crate::fsio::parent(&list))?;
        std::fs::OpenOptions::new().append(true).create(true).open(list)?.write_all(line(&key).as_bytes())
    }

    /// The pass came to every file: what it did not meet is gone, and goes from the list.
    fn keep_all(&self) -> io::Result<()> {
        if self.never == self.known {
            return Ok(());
        }
        let list: String = self.never.iter().map(line).collect();
        crate::fsio::publish_file_unlaned(&self.data.join(NEVER), list.as_bytes()).map_err(io::Error::other)
    }
}

fn line(key: &u64) -> String {
    format!("{key:016x}\n")
}

fn is_settled(changed: std::time::SystemTime) -> bool {
    mixdog_rt::wall_clock!().duration_since(changed).is_ok_and(|since| since >= SETTLED)
}

fn may_pack(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;

    use windows_sys::Win32::Storage::FileSystem as fs;
    // What the system keeps in another way already, or a sync client holds elsewhere: reading that would fetch it.
    const NOT: u32 = fs::FILE_ATTRIBUTE_COMPRESSED
        | fs::FILE_ATTRIBUTE_ENCRYPTED
        | fs::FILE_ATTRIBUTE_SPARSE_FILE
        | fs::FILE_ATTRIBUTE_REPARSE_POINT
        | fs::FILE_ATTRIBUTE_OFFLINE
        | fs::FILE_ATTRIBUTE_RECALL_ON_OPEN
        | fs::FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS;
    // A cluster is the least the disk gives.
    meta.len() > 4096 && meta.file_attributes() & NOT == 0
}

/// `error`, told as [`io::ErrorKind::Unsupported`] when the volume packs no files at all: an NTFS volume without the feature knows
/// no such request.
fn of_volume(error: io::Error) -> io::Error {
    match error.raw_os_error().map(|code| code as u32) {
        Some(ERROR_INVALID_FUNCTION | ERROR_NOT_SUPPORTED) => io::ErrorKind::Unsupported.into(),
        _ => error,
    }
}

/// Packs the file at `path`: the bytes the disk has back, 0 for one that was packed already, `None` for one that is not worth it.
fn pack(path: &Path) -> io::Result<Option<u64>> {
    use std::io::Read;
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationByHandleW;
    use windows_sys::Win32::System::IO::DeviceIoControl;

    const FSCTL_SET_EXTERNAL_BACKING: u32 = 0x9_030c;
    const FSCTL_GET_EXTERNAL_BACKING: u32 = 0x9_0310;
    /// `WOF_EXTERNAL_INFO` (version 1, `WOF_PROVIDER_FILE`), then `FILE_PROVIDER_EXTERNAL_INFO_V1` (version 1,
    /// `FILE_PROVIDER_COMPRESSION_XPRESS16K`, no flags).
    const XPRESS16K: [u32; 5] = [1, 2, 1, 3, 0];

    let mut file = std::fs::File::open(path)?;
    let mut system = [0u16; 16];
    let null = std::ptr::null_mut();
    // SAFETY: the handle is open for the call, `system` is a buffer of the length told, and null asks for nothing of the rest.
    let told = unsafe { GetVolumeInformationByHandleW(file.as_raw_handle(), null, 0, null.cast(), null.cast(), null.cast(), system.as_mut_ptr(), 16) };
    if told == 0 {
        return Err(io::Error::last_os_error());
    }
    if !system.starts_with(&[b'N', b'T', b'F', b'S', 0].map(u16::from)) {
        return Err(io::ErrorKind::Unsupported.into());
    }
    let control = |file: &std::fs::File, code: u32, given: &[u32], told: &mut [u32]| {
        let mut length = 0;
        // SAFETY: the handle is open for the call, and both buffers are of the sizes told.
        let done = unsafe {
            DeviceIoControl(
                file.as_raw_handle(),
                code,
                given.as_ptr().cast(),
                size_of_val(given) as u32,
                told.as_mut_ptr().cast(),
                size_of_val(told) as u32,
                &mut length,
                std::ptr::null_mut(),
            )
        };
        if done == 0 { Err(of_volume(io::Error::last_os_error())) } else { Ok(()) }
    };
    match control(&file, FSCTL_GET_EXTERNAL_BACKING, &[], &mut [0; 16]) {
        Ok(()) => return Ok(Some(0)),
        Err(error) if error.kind() == io::ErrorKind::Unsupported => return Err(error),
        // It is not packed.
        Err(_) => {}
    }
    let mut start = [0; 12];
    let read = file.read(&mut start)?;
    if is_picture(&start[..read]) {
        return Ok(None);
    }
    let taken = |file: &std::fs::File| crate::blob_gc::windows_links_and_disk_bytes(file).map_or(0, |(_, bytes)| bytes);
    let before = taken(&file);
    match control(&file, FSCTL_SET_EXTERNAL_BACKING, &XPRESS16K, &mut []) {
        Ok(()) => Ok(Some(before.saturating_sub(taken(&file)))),
        Err(error) if error.raw_os_error() == Some(ERROR_COMPRESSION_NOT_BENEFICIAL as i32) => Ok(None),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
#[path = "packed_tests.rs"]
mod tests;
