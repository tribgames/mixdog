//! The disk reserve: [`RESERVE_BYTES`] of the data directory's volume held by a file of their own, given up when the
//! conversation log or its index meets a full disk, so what was said last has a chance to be saved, and to a clean-up, which
//! frees more than it has to write but must write first. It is a help and no
//! guarantee: any other program on the volume may take the room first, and what needs more than it still fails and is kept as
//! any failed save is. The one file serves every core on the data directory: whichever meets the full disk first gives it up,
//! and whichever finds ample room again makes it.

use std::io;
use std::io::Seek;
use std::io::SeekFrom;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use mixdog_fsio::OpenOptions;
use mixdog_fsio::Unlaned;
use mixdog_fsio::WriteProof;
use mixdog_fsio::space::is_disk_full;
use mixdog_fsio::space::volume_space;
use rand::RngCore;

use crate::fsio::IoError;
use crate::log::LogFile;
use crate::log::OsIo;
use crate::log::WriterIo;

pub const RESERVE_BYTES: u64 = 16 * 1024 * 1024;
pub const RESERVE_FILE: &str = "disk-reserve";

pub struct Reserve {
    path: PathBuf,
    /// This process saw the reserve whole and has not given it up since: when it is gone at a full disk, another core gave
    /// it up and its room serves this one's write too.
    seen: AtomicBool,
}

impl Reserve {
    pub fn new(data_dir: &Path) -> Self {
        Self { path: data_dir.join(RESERVE_FILE), seen: AtomicBool::new(false) }
    }

    /// Makes the reserve when it is missing or incomplete and its volume has ample room. Another core making it is left to
    /// it. Every byte is written, and none repeats: neither a sparse file nor a compressing volume gives them out for less.
    pub fn keep<P: WriteProof>(&self, proof: &P) -> io::Result<()> {
        if self.whole(proof) {
            self.seen.store(true, Ordering::SeqCst);
            return Ok(());
        }
        if volume_space(proof, &self.path).is_some_and(|space| !space.ample()) {
            return Ok(());
        }
        let mut file = OpenOptions::new().read(true).write(true).create(true).open(proof, &self.path)?;
        if file.try_lock(proof).is_err() || self.whole(proof) {
            return Ok(());
        }
        let written = (|| {
            file.set_len(proof, 0)?;
            file.seek(SeekFrom::Start(0))?;
            let mut part = vec![0u8; 1024 * 1024];
            for _ in 0..RESERVE_BYTES / part.len() as u64 {
                rand::rng().fill_bytes(&mut part);
                file.write_all(&part)?;
            }
            file.sync_all(proof)
        })();
        if written.is_err() {
            let _ = file.set_len(proof, 0);
        }
        self.seen.store(written.is_ok(), Ordering::SeqCst);
        written
    }

    fn whole<P: WriteProof>(&self, proof: &P) -> bool {
        mixdog_fsio::metadata(proof, &self.path).is_ok_and(|meta| meta.len() >= RESERVE_BYTES)
    }

    /// Before work that frees room but writes first, in files whose owners do not repeat a write: gives the reserve up where its
    /// volume has less left than it holds.
    pub fn make_room<P: WriteProof>(&self, proof: &P) {
        if volume_space(proof, &self.path).is_some_and(|space| space.free < RESERVE_BYTES) {
            self.release();
        }
    }

    /// Gives the reserve up after a write met a full disk; true when that may have left room, by this process or by another
    /// core since this one last saw it.
    pub fn release(&self) -> bool {
        let seen = self.seen.swap(false, Ordering::SeqCst);
        match mixdog_fsio::remove_file(&Unlaned, &self.path) {
            Ok(()) => {
                mixdog_rt::node_stderr!("[session-store] the disk is full: {} was given up", self.path.display());
                true
            }
            Err(error) => seen && error.kind() == io::ErrorKind::NotFound,
        }
    }
}

/// The log's file operations over a [`Reserve`]: a write a full disk refused gives it up and is repeated once.
pub struct ReservedIo {
    reserve: std::sync::Arc<Reserve>,
}

impl ReservedIo {
    pub fn new(reserve: std::sync::Arc<Reserve>) -> Self {
        Self { reserve }
    }
}

impl WriterIo for ReservedIo {
    fn open_append(&self, path: &Path) -> io::Result<Box<dyn LogFile>> {
        OsIo.open_append(path)
    }

    fn publish(&self, path: &Path, bytes: &[u8]) -> Result<(), IoError> {
        OsIo.publish(path, bytes)
    }

    fn make_room(&self, error: &io::Error) -> bool {
        is_disk_full(error) && self.reserve.release()
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::disallowed_methods, reason = "tests inspect the reserve file directly")]

    use mixdog_fsio::space::GIB;
    use mixdog_fsio::space::Space;
    use mixdog_fsio::space::testing::set_space;

    use super::*;

    fn full() -> io::Error {
        io::ErrorKind::StorageFull.into()
    }

    fn len(dir: &Path) -> Option<u64> {
        std::fs::metadata(dir.join(RESERVE_FILE)).ok().map(|meta| meta.len())
    }

    fn data(free: u64) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        set_space(dir.path(), Some(Space { free, total: 1000 * GIB }));
        dir
    }

    #[test]
    fn the_reserve_is_16_mb_of_bytes_no_volume_can_store_for_less() {
        let dir = data(100 * GIB);
        Reserve::new(dir.path()).keep(&Unlaned).unwrap();
        let bytes = std::fs::read(dir.path().join(RESERVE_FILE)).unwrap();
        assert_eq!(bytes.len() as u64, RESERVE_BYTES);
        let packed = zstd::bulk::compress(&bytes, 3).unwrap();
        assert!(packed.len() >= bytes.len(), "compressed to {}", packed.len());
    }

    #[test]
    fn the_reserve_is_made_again_only_with_ample_room() {
        let dir = data(3 * GIB);
        let reserve = Reserve::new(dir.path());
        reserve.keep(&Unlaned).unwrap();
        assert_eq!(len(dir.path()), None, "just above critical is not ample");
        set_space(dir.path(), Some(Space { free: 4 * GIB, total: 1000 * GIB }));
        reserve.keep(&Unlaned).unwrap();
        assert_eq!(len(dir.path()), Some(RESERVE_BYTES));
        assert!(ReservedIo::new(std::sync::Arc::new(reserve)).make_room(&full()));
        assert_eq!(len(dir.path()), None);
    }

    /// Not told by the test but read from the disk it runs on: the reserve, there or empty, is a file.
    #[test]
    fn the_room_is_read_with_the_reserve_there() {
        let dir = tempfile::tempdir().unwrap();
        let reserve = Reserve::new(dir.path());
        for bytes in [0, RESERVE_BYTES] {
            std::fs::File::create(&reserve.path).unwrap().set_len(bytes).unwrap();
            let total = |path: &Path| volume_space(&Unlaned, path).map(|space| space.total);
            assert!(total(dir.path()).is_some());
            assert_eq!(total(&reserve.path), total(dir.path()), "{bytes}");
        }
    }

    /// An empty file, as a failed writing leaves it, is filled once there is ample room, and not before.
    #[test]
    fn an_empty_reserve_is_filled_with_ample_room_only() {
        let dir = data(3 * GIB);
        let reserve = Reserve::new(dir.path());
        std::fs::write(&reserve.path, b"").unwrap();
        reserve.keep(&Unlaned).unwrap();
        assert_eq!(len(dir.path()), Some(0));
        set_space(dir.path(), Some(Space { free: 4 * GIB, total: 1000 * GIB }));
        reserve.keep(&Unlaned).unwrap();
        assert_eq!(len(dir.path()), Some(RESERVE_BYTES));
    }

    #[test]
    fn only_a_full_disk_gives_the_reserve_up() {
        let dir = data(100 * GIB);
        let reserve = std::sync::Arc::new(Reserve::new(dir.path()));
        reserve.keep(&Unlaned).unwrap();
        let io = ReservedIo::new(reserve);
        assert!(!io.make_room(&io::ErrorKind::PermissionDenied.into()));
        assert_eq!(len(dir.path()), Some(RESERVE_BYTES));
    }

    #[test]
    fn a_clean_up_gets_the_reserve_only_where_less_than_it_is_left() {
        let dir = data(100 * GIB);
        let reserve = Reserve::new(dir.path());
        reserve.keep(&Unlaned).unwrap();
        for (free, left) in [(RESERVE_BYTES, Some(RESERVE_BYTES)), (RESERVE_BYTES - 1, None)] {
            set_space(dir.path(), Some(Space { free, total: 1000 * GIB }));
            reserve.make_room(&Unlaned);
            assert_eq!(len(dir.path()), left, "{free} free");
        }
    }

    /// Two cores hold one file: each repeats its write once for it, whoever gave it up, and neither again.
    #[test]
    fn two_cores_share_one_reserve() {
        let dir = data(100 * GIB);
        let (one, two) = (Reserve::new(dir.path()), Reserve::new(dir.path()));
        one.keep(&Unlaned).unwrap();
        let made = std::fs::read(dir.path().join(RESERVE_FILE)).unwrap();
        two.keep(&Unlaned).unwrap();
        assert!(std::fs::read(dir.path().join(RESERVE_FILE)).unwrap() == made, "the second core keeps the first one's file");
        assert!(one.release() && two.release());
        assert!(!one.release() && !two.release());
    }

    /// A start that died while it wrote the reserve leaves a short file: the next one completes it, unless its maker still is at it.
    #[test]
    fn an_incomplete_reserve_is_completed_and_one_being_made_is_left_alone() {
        let dir = data(100 * GIB);
        let path = dir.path().join(RESERVE_FILE);
        std::fs::write(&path, b"short").unwrap();
        let reserve = Reserve::new(dir.path());
        let maker = OpenOptions::new().read(true).write(true).open(&Unlaned, &path).unwrap();
        maker.lock(&Unlaned).unwrap();
        reserve.keep(&Unlaned).unwrap();
        assert_eq!(len(dir.path()), Some(5));
        drop(maker);
        reserve.keep(&Unlaned).unwrap();
        assert_eq!(len(dir.path()), Some(RESERVE_BYTES));
    }
}
