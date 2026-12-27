//! What the footer reads of the machine: the files of the data directory and Claude Code's, and whether a process is alive.
//!
//! The render reads them from a background job, never on its own call stack, so the reads are blocking ones; a [`DiskIo`]
//! carries the proof the lane contract asks of a blocking read ([`mixdog_fsio::ReadProof`]), and a test hands the footer an
//! in-memory [`StatusIo`].

use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::path::Path;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use mixdog_fsio::ReadProof;

/// What a file is: its length, when it was created and when it was last written (epoch ms).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FileStat {
    pub len: u64,
    pub created_ms: u128,
    pub mtime_ms: f64,
}

/// The reads of the footer.
pub trait StatusIo: Send + Sync {
    /// The text of a file; `None` when it cannot be read.
    fn read_text(&self, path: &Path) -> Option<String>;
    /// `stat` of a file; `None` when it does not exist.
    fn stat(&self, path: &Path) -> Option<FileStat>;
    /// `len` bytes of a file from `offset` (fewer at its end); `None` when it cannot be read.
    fn read_range(&self, path: &Path, offset: u64, len: usize) -> Option<Vec<u8>>;
    /// The names in a directory; `None` when it cannot be listed.
    fn list_dir(&self, path: &Path) -> Option<Vec<String>>;
    /// `isPidAlive(pid)`: a process with this pid exists (one this process may not signal counts).
    fn pid_alive(&self, pid: u64) -> bool;
}

/// [`StatusIo`] over the disk, run under the proof `proof` that blocking reads may happen where it is used.
pub struct DiskIo<P> {
    proof: P,
}

impl<P> DiskIo<P> {
    pub fn new(proof: P) -> Self {
        Self { proof }
    }
}

fn epoch_ms(time: SystemTime) -> Option<u128> {
    time.duration_since(UNIX_EPOCH).ok().map(|elapsed| elapsed.as_millis())
}

impl<P: ReadProof + Send + Sync> StatusIo for DiskIo<P> {
    fn read_text(&self, path: &Path) -> Option<String> {
        mixdog_fsio::read_to_string(&self.proof, path).ok()
    }

    fn stat(&self, path: &Path) -> Option<FileStat> {
        let meta = mixdog_fsio::metadata(&self.proof, path).ok()?;
        let mtime_ms = meta.modified().ok().and_then(epoch_ms).map_or(0.0, |ms| ms as f64);
        Some(FileStat { len: meta.len(), created_ms: meta.created().ok().and_then(epoch_ms).unwrap_or(0), mtime_ms })
    }

    fn read_range(&self, path: &Path, offset: u64, len: usize) -> Option<Vec<u8>> {
        let mut file = mixdog_fsio::File::open(&self.proof, path).ok()?;
        file.seek(SeekFrom::Start(offset)).ok()?;
        let mut bytes = Vec::with_capacity(len.min(1 << 20));
        file.take(len as u64).read_to_end(&mut bytes).ok()?;
        Some(bytes)
    }

    fn list_dir(&self, path: &Path) -> Option<Vec<String>> {
        let entries = mixdog_fsio::read_dir(&self.proof, path).ok()?;
        Some(entries.filter_map(Result::ok).map(|entry| entry.file_name().to_string_lossy().into_owned()).collect())
    }

    fn pid_alive(&self, pid: u64) -> bool {
        u32::try_from(pid).is_ok_and(mixdog_statefile::process_exists)
    }
}
