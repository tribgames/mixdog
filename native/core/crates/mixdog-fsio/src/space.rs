//! The room on a volume, and the two levels at which it is too little.

use std::io;
use std::path::Path;
use std::path::PathBuf;

use crate::proof::ReadProof;

pub const GIB: u64 = 1024 * 1024 * 1024;

/// What this user can still write to a volume, and its size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Space {
    pub free: u64,
    pub total: u64,
}

impl Space {
    /// The free bytes a volume must keep: 15 GB, or 5 % of a volume smaller than 300 GB.
    pub fn low_mark(&self) -> u64 {
        (15 * GIB).min(self.total / 20)
    }

    /// The free bytes heavy work needs to start: 3 GB, or 2 % of a volume smaller than 150 GB.
    pub fn critical_mark(&self) -> u64 {
        (3 * GIB).min(self.total / 50)
    }

    /// Below the low mark; a volume that `was_low` stays so until 1.25 times the mark is free.
    pub fn low(&self, was_low: bool) -> bool {
        let mark = self.low_mark();
        self.free < if was_low { mark + mark / 4 } else { mark }
    }

    pub fn critical(&self) -> bool {
        self.free < self.critical_mark()
    }

    /// Room enough to take some of it for a reserve: the critical level with the same distance a low volume recovers by.
    pub fn ample(&self) -> bool {
        let mark = self.critical_mark();
        self.free >= mark + mark / 4
    }
}

/// The space of the volume that holds `path`, or its nearest existing parent; `None` when it cannot be read.
pub fn volume_space<P: ReadProof>(_proof: &P, path: &Path) -> Option<Space> {
    #[cfg(feature = "elide-syncs")]
    if let Some(told) = testing::told(path) {
        return told;
    }
    read_space(existing(path)?)
}

/// The free bytes of `path`'s volume when they are below the critical level: heavy work does not start then.
pub fn critically_low<P: ReadProof>(proof: &P, path: &Path) -> Option<u64> {
    volume_space(proof, path).filter(Space::critical).map(|space| space.free)
}

/// What a refusal of heavy work on a critically low volume says, the same for each of them: the desktop translates this sentence.
pub fn critical_text(free: u64) -> String {
    format!("The disk is almost full ({} free). Free up space, then try again.", if free == 0 { "0 B".to_owned() } else { format_byte_size(free) })
}

/// The desktop's byte size text.
pub fn format_byte_size(bytes: u64) -> String {
    if bytes == 0 {
        return String::new();
    }
    let units = ["B", "KB", "MB", "GB", "TB"];
    let (mut value, mut unit) = (bytes as f64, 0);
    while value >= 1024.0 && unit < units.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if value >= 10.0 || unit == 0 { format!("{} {}", value.round() as u64, units[unit]) } else { format!("{value:.1} {}", units[unit]) }
}

/// Where the volume of `path` (or of its nearest existing parent) is mounted: `C:\`, `/`, `/mnt/data`. One volume has one root.
pub fn volume_root<P: ReadProof>(_proof: &P, path: &Path) -> Option<PathBuf> {
    root_of(existing(path)?)
}

/// The write failed because the volume, or this user's share of it, is full.
pub fn is_disk_full(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded)
        // ERROR_DISK_QUOTA_EXCEEDED, which not every std maps to a kind.
        || (cfg!(windows) && error.raw_os_error() == Some(1295))
}

fn existing(path: &Path) -> Option<&Path> {
    path.ancestors().find(|dir| dir.exists())
}

#[cfg(unix)]
#[allow(clippy::unnecessary_cast, reason = "the fields have other types on other systems")]
fn read_space(dir: &Path) -> Option<Space> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    // SAFETY: `statvfs` is plain data.
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `path` is NUL-terminated and `stat` is a valid out-pointer.
    if unsafe { libc::statvfs(path.as_ptr(), &mut stat) } != 0 {
        return None;
    }
    let unit = stat.f_frsize as u64;
    Some(Space { free: (stat.f_bavail as u64).saturating_mul(unit), total: (stat.f_blocks as u64).saturating_mul(unit) })
}

#[cfg(windows)]
fn read_space(dir: &Path) -> Option<Space> {
    let wide = wide(dir);
    let (mut free, mut total) = (0u64, 0u64);
    // SAFETY: `wide` is NUL-terminated, `free` and `total` are valid out-pointers, and the last one may be null.
    let read = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, &mut total, std::ptr::null_mut()) };
    (read != 0).then_some(Space { free, total })
}

#[cfg(windows)]
fn wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

#[cfg(windows)]
fn root_of(dir: &Path) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let wide = wide(dir);
    let mut root = vec![0u16; wide.len().max(260) + 1];
    // SAFETY: `wide` is NUL-terminated and `root` is writable for the length given.
    let read = unsafe { windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW(wide.as_ptr(), root.as_mut_ptr(), root.len() as u32) };
    let end = root.iter().position(|unit| *unit == 0)?;
    (read != 0).then(|| PathBuf::from(std::ffi::OsString::from_wide(&root[..end])))
}

#[cfg(unix)]
fn root_of(dir: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let dir = dir.canonicalize().ok()?;
    let device = dir.metadata().ok()?.dev();
    dir.ancestors().take_while(|dir| dir.metadata().is_ok_and(|meta| meta.dev() == device)).last().map(Path::to_path_buf)
}

/// Test seam: what a folder's volume is said to hold, in place of the disk the test runs on.
#[cfg(feature = "elide-syncs")]
pub mod testing {
    use std::path::Path;
    use std::path::PathBuf;
    use std::sync::Mutex;

    use super::Space;

    static TOLD: Mutex<Vec<(PathBuf, Option<Space>)>> = Mutex::new(Vec::new());

    /// From now on the volume of `folder` and of all under it holds `space` (`None`: it cannot be read).
    pub fn set_space(folder: &Path, space: Option<Space>) {
        let mut told = TOLD.lock().unwrap_or_else(|e| e.into_inner());
        told.retain(|(of, _)| of != folder);
        told.push((folder.to_path_buf(), space));
    }

    pub(super) fn told(path: &Path) -> Option<Option<Space>> {
        TOLD.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(of, _)| path.starts_with(of)).map(|(_, space)| *space)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proof::Unlaned;

    fn space(free: u64, total: u64) -> Space {
        Space { free, total }
    }

    #[test]
    fn a_big_drive_is_low_below_15_gb_and_a_small_one_below_a_twentieth() {
        assert!(!space(15 * GIB, 1000 * GIB).low(false));
        assert!(space(15 * GIB - 1, 1000 * GIB).low(false));
        assert!(!space(5 * GIB, 100 * GIB).low(false));
        assert!(space(5 * GIB - 1, 100 * GIB).low(false));
    }

    #[test]
    fn a_low_drive_is_over_only_at_a_quarter_more_than_the_mark() {
        let total = 1000 * GIB;
        let over = 15 * GIB + 15 * GIB / 4;
        assert!(space(16 * GIB, total).low(true) && !space(16 * GIB, total).low(false));
        assert!(space(over - 1, total).low(true));
        assert!(!space(over, total).low(true));
    }

    #[test]
    fn a_big_drive_is_critical_below_3_gb_and_a_small_one_below_a_fiftieth() {
        assert!(!space(3 * GIB, 1000 * GIB).critical() && space(3 * GIB - 1, 1000 * GIB).critical());
        assert!(!space(2 * GIB, 100 * GIB).critical() && space(2 * GIB - 1, 100 * GIB).critical());
        assert!(!space(3 * GIB, 1000 * GIB).ample() && space(4 * GIB, 1000 * GIB).ample());
    }

    #[test]
    fn a_full_disk_and_a_spent_quota_are_told_from_other_failures() {
        #[cfg(windows)]
        let full = [112, 39, 1295];
        #[cfg(unix)]
        let full = [libc::ENOSPC, libc::EDQUOT];
        for code in full {
            assert!(is_disk_full(&io::Error::from_raw_os_error(code)), "{code}");
        }
        assert!(!is_disk_full(&io::ErrorKind::PermissionDenied.into()));
    }

    #[test]
    fn a_path_not_there_yet_reads_the_volume_of_its_nearest_folder() {
        let here = std::env::temp_dir();
        let missing = here.join("mixdog-no-such-folder/below/it");
        let space = volume_space(&Unlaned, &missing).expect("the temp folder's volume is readable");
        assert!(space.total >= space.free && space.total > 0);
        let root = volume_root(&Unlaned, &missing).expect("a root");
        assert_eq!(Some(&root), volume_root(&Unlaned, &here).as_ref());
        assert_eq!(volume_root(&Unlaned, &root).as_ref(), Some(&root));
    }

    #[test]
    fn a_volume_that_cannot_be_read_is_not_critical() {
        let folder = Path::new("/told/unreadable");
        testing::set_space(folder, None);
        assert_eq!(critically_low(&Unlaned, &folder.join("a")), None);
        testing::set_space(folder, Some(space(GIB, 1000 * GIB)));
        assert_eq!(critically_low(&Unlaned, &folder.join("a")), Some(GIB));
    }
}
