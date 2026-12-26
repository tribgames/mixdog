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

/// The space of the volume that holds `path`, or the nearest folder there is on the way to it; `None` when it cannot be read.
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

/// What a refusal of heavy work on a critically low volume says, the same for each of them. The free bytes go beside it under a
/// code of the refusing part: a surface words the refusal from those.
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

/// A volume: `id` is one however a path leads to it, `root` a place it is mounted at, to name it by (`C:\`, `/`, `/mnt/data`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Volume {
    pub id: String,
    pub root: PathBuf,
}

/// The volume of `path`, or of the nearest folder there is on the way to it.
pub fn volume_of<P: ReadProof>(_proof: &P, path: &Path) -> Option<Volume> {
    #[cfg(feature = "elide-syncs")]
    if let Some(told) = testing::told_volume(path) {
        return Some(told);
    }
    read_volume(existing(path)?)
}

/// The write failed because the volume, or this user's share of it, is full.
pub fn is_disk_full(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded)
        // ERROR_DISK_QUOTA_EXCEEDED, which not every std maps to a kind.
        || (cfg!(windows) && error.raw_os_error() == Some(1295))
}

/// `path` or the nearest folder above it: Windows refuses to tell the room of a file.
fn existing(path: &Path) -> Option<&Path> {
    path.ancestors().find(|dir| dir.is_dir())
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

/// The volume by its own name, which no letter, case or folder it is mounted at changes; a share, which has none, by its root.
#[cfg(windows)]
fn read_volume(dir: &Path) -> Option<Volume> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Storage::FileSystem::GetVolumeNameForVolumeMountPointW;
    use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;
    let text = |units: &[u16]| Some(std::ffi::OsString::from_wide(&units[..units.iter().position(|unit| *unit == 0)?]).to_string_lossy().into_owned());
    // The real path: a letter made by `subst` leads to the volume under it.
    let path = wide(&dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf()));
    let mut root = vec![0u16; path.len().max(260) + 1];
    // SAFETY: `path` is NUL-terminated and `root` is writable for the length given.
    if unsafe { GetVolumePathNameW(path.as_ptr(), root.as_mut_ptr(), root.len() as u32) } == 0 {
        return None;
    }
    let mut name = [0u16; 64];
    // SAFETY: `root` was NUL-terminated by the call above and `name` is writable for the length given.
    let named = unsafe { GetVolumeNameForVolumeMountPointW(root.as_ptr(), name.as_mut_ptr(), name.len() as u32) } != 0;
    let root = text(&root)?;
    let id = if named { text(&name)? } else { root.to_lowercase() };
    let shown = match root.strip_prefix(r"\\?\UNC\") {
        Some(share) => format!(r"\\{share}"),
        None => root.strip_prefix(r"\\?\").unwrap_or(&root).to_owned(),
    };
    Some(Volume { id, root: PathBuf::from(shown) })
}

/// The volume by its device, which every bind mount of it shares.
#[cfg(unix)]
fn read_volume(dir: &Path) -> Option<Volume> {
    use std::os::unix::fs::MetadataExt;
    let device_of = |dir: &Path| dir.metadata().ok().map(|meta| meta.dev());
    let mut dir = dir.canonicalize().ok()?;
    let mut device = device_of(&dir)?;
    // The user's folders on macOS are firmlinks of `/` into a volume of its own, which shares the room of the system's.
    if cfg!(target_os = "macos") && device_of(Path::new("/System/Volumes/Data")) == Some(device) {
        dir = PathBuf::from("/");
        device = device_of(&dir)?;
    }
    let root = dir.ancestors().take_while(|dir| device_of(dir) == Some(device)).last()?.to_path_buf();
    Some(Volume { id: device.to_string(), root })
}

/// Test seam: what a folder's volume is said to hold, in place of the disk the test runs on.
#[cfg(feature = "elide-syncs")]
pub mod testing {
    use std::path::Path;
    use std::path::PathBuf;
    use std::sync::Mutex;

    use super::Space;
    use super::Volume;

    static TOLD: Mutex<Vec<(PathBuf, Option<Space>)>> = Mutex::new(Vec::new());
    static VOLUMES: Mutex<Vec<(PathBuf, Volume)>> = Mutex::new(Vec::new());

    /// From now on `folder` and all under it is on `volume`.
    pub fn set_volume(folder: &Path, volume: Volume) {
        VOLUMES.lock().unwrap_or_else(|e| e.into_inner()).push((folder.to_path_buf(), volume));
    }

    pub(super) fn told_volume(path: &Path) -> Option<Volume> {
        VOLUMES.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(of, _)| path.starts_with(of)).map(|(_, volume)| volume.clone())
    }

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
        let volume = volume_of(&Unlaned, &missing).expect("a volume");
        assert_eq!(Some(&volume), volume_of(&Unlaned, &here).as_ref());
        assert_eq!(volume_of(&Unlaned, &volume.root).as_ref(), Some(&volume));
    }

    /// Windows tells the room of a folder alone.
    #[test]
    fn a_file_reads_the_volume_it_is_on() {
        let file = std::env::temp_dir().join(format!("mixdog-space-{}", std::process::id()));
        std::fs::write(&file, "").unwrap();
        let (space, volume, below) = (volume_space(&Unlaned, &file), volume_of(&Unlaned, &file), volume_space(&Unlaned, &file.join("below")));
        std::fs::remove_file(&file).unwrap();
        let here = std::env::temp_dir();
        let total = volume_space(&Unlaned, &here).map(|space| space.total);
        assert!(total.is_some());
        assert_eq!([space, below].map(|space| space.map(|space| space.total)), [total; 2]);
        assert_eq!(volume, volume_of(&Unlaned, &here));
    }

    #[cfg(windows)]
    #[test]
    fn a_volume_is_one_whatever_the_case_of_the_letter_it_is_named_by() {
        let here = std::env::temp_dir().to_string_lossy().into_owned();
        let [upper, lower] = [here.to_uppercase(), here.to_lowercase()].map(|path| volume_of(&Unlaned, Path::new(&path)).expect("a volume"));
        assert_eq!(upper, lower);
        assert!(!upper.root.to_string_lossy().starts_with(r"\\?\"), "{}", upper.root.display());
    }

    #[cfg(unix)]
    #[test]
    fn a_volume_is_one_by_its_device_whatever_link_leads_to_it() {
        let dir = std::env::temp_dir().join(format!("mixdog-volume-{}", std::process::id()));
        std::os::unix::fs::symlink("/", &dir).unwrap();
        let linked = volume_of(&Unlaned, &dir);
        std::fs::remove_file(&dir).unwrap();
        assert_eq!(linked, volume_of(&Unlaned, Path::new("/")));
    }

    /// The sealed system volume and the one the user's folders are on have a device each, and share their room.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_system_volume_and_the_users_folders_are_one_volume() {
        let root = volume_of(&Unlaned, Path::new("/")).expect("a volume");
        assert_eq!(root.root, Path::new("/"));
        for path in ["/Users", "/private/var/folders", "/System/Volumes/Data"] {
            assert_eq!(volume_of(&Unlaned, Path::new(path)).as_ref(), Some(&root), "{path}");
        }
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
