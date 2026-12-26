//! What files take on the disk: the bytes allocated to them, each file once however many names it has. Links are not
//! followed.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::time::Duration;
use std::time::SystemTime;

use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;
use serde::Deserialize;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

/// How long the size of a folder stands while its own times say nothing: what changes deep in it leaves them as they are.
const STANDS: Duration = Duration::from_secs(24 * 60 * 60);
/// The same of a folder something works in.
const STANDS_IN_USE: Duration = Duration::from_secs(60 * 60);
/// How long one lane job measures before other maintenance gets its turn.
const TURN: Duration = Duration::from_secs(1);

/// Volume and number of a file with several names, and its bytes.
type Linked = (u64, u64, u64);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    /// Of files all of whose names are inside: what their removal frees.
    pub own: u64,
    /// The files with a name elsewhere too.
    pub linked: Vec<Linked>,
}

/// One measured path.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Leaf {
    size: Size,
    /// The path's own time and size when it was measured, and when that was (epoch ms).
    stamp: (u64, u64),
    at: u64,
}

fn millis(at: SystemTime) -> u64 {
    u64::try_from(at.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis()).unwrap_or(u64::MAX)
}

fn stamp_of(meta: &std::fs::Metadata) -> (u64, u64) {
    (meta.modified().map_or(0, millis), if meta.is_file() { meta.len() } else { 0 })
}

/// The bytes a file takes, its names, and its identity on its volume.
#[cfg(unix)]
fn facts(_: &InLane<MaintenanceIo>, _: &Path, meta: &std::fs::Metadata) -> Option<(u64, u64, (u64, u64))> {
    use std::os::unix::fs::MetadataExt;
    Some((meta.blocks() * 512, meta.nlink(), (meta.dev(), meta.ino())))
}

#[cfg(windows)]
fn facts(lane: &InLane<MaintenanceIo>, path: &Path, _: &std::fs::Metadata) -> Option<(u64, u64, (u64, u64))> {
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Storage::FileSystem as fs;
    let file = mixdog_fsio::OpenOptions::new()
        .access_mode(fs::FILE_READ_ATTRIBUTES)
        .share_mode(fs::FILE_SHARE_READ | fs::FILE_SHARE_WRITE | fs::FILE_SHARE_DELETE)
        .custom_flags(fs::FILE_FLAG_OPEN_REPARSE_POINT)
        .open(lane, path)
        .ok()?;
    let mut told = fs::FILE_STANDARD_INFO::default();
    let size = u32::try_from(std::mem::size_of::<fs::FILE_STANDARD_INFO>()).ok()?;
    // SAFETY: the handle is open for the call, and `told` is a plain out struct of the size told.
    let read = unsafe { fs::GetFileInformationByHandleEx(file.as_raw_handle(), fs::FileStandardInfo, std::ptr::from_mut(&mut told).cast(), size) };
    if read == 0 {
        return None;
    }
    let (bytes, names) = (u64::try_from(told.AllocationSize).unwrap_or(0), u64::from(told.NumberOfLinks));
    if names < 2 {
        return Some((bytes, names, (0, 0)));
    }
    let mut by_handle = fs::BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: as above.
    if unsafe { fs::GetFileInformationByHandle(file.as_raw_handle(), &mut by_handle) } == 0 {
        return None;
    }
    let number = u64::from(by_handle.nFileIndexHigh) << 32 | u64::from(by_handle.nFileIndexLow);
    Some((bytes, names, (u64::from(by_handle.dwVolumeSerialNumber), number)))
}

/// The size of `path` and all below it; what cannot be read is passed over. `None` when `stop` fired.
pub fn measure(lane: &InLane<MaintenanceIo>, path: &Path, stop: &CancellationToken) -> Option<Size> {
    let mut size = Size::default();
    let mut linked: HashMap<(u64, u64), (u64, u64, u64)> = HashMap::new();
    // The real path, which on Windows reaches below the path limit; the path itself may be a link.
    let real = path.parent().and_then(|parent| Some(mixdog_fsio::canonicalize(lane, parent).ok()?.join(path.file_name()?)));
    let mut unread = vec![real.unwrap_or_else(|| path.to_path_buf())];
    while let Some(path) = unread.pop() {
        mixdog_rt::job_progress();
        if stop.is_cancelled() {
            return None;
        }
        let Ok(meta) = mixdog_fsio::symlink_metadata(lane, &path) else { continue };
        if meta.is_dir() {
            unread.extend(mixdog_fsio::read_dir(lane, &path).into_iter().flatten().flatten().map(|entry| entry.path()));
        } else if meta.is_file()
            && let Some((bytes, names, id)) = facts(lane, &path, &meta)
        {
            if names < 2 {
                size.own += bytes;
            } else {
                let found = linked.entry(id).or_insert((bytes, names, 0));
                found.2 += 1;
            }
        }
    }
    for ((volume, number), (bytes, names, seen)) in linked {
        if seen >= names {
            size.own += bytes;
        } else {
            size.linked.push((volume, number, bytes));
        }
    }
    size.linked.sort_unstable();
    Some(size)
}

/// The paths to measure below `roots` so that each of `items` has a size of its own: an item's path, and whatever lies beside
/// one, whole.
pub fn leaves(lane: &InLane<MaintenanceIo>, roots: &[PathBuf], items: &HashSet<PathBuf>) -> Vec<PathBuf> {
    let above: HashSet<&Path> = items.iter().flat_map(|path| path.ancestors().skip(1)).collect();
    let (mut unread, mut leaves) = (roots.to_vec(), Vec::new());
    while let Some(path) = unread.pop() {
        mixdog_rt::job_progress();
        let Ok(meta) = mixdog_fsio::symlink_metadata(lane, &path) else { continue };
        if meta.is_dir() && !items.contains(&path) && above.contains(path.as_path()) {
            unread.extend(mixdog_fsio::read_dir(lane, &path).into_iter().flatten().flatten().map(|entry| entry.path()));
        } else {
            leaves.push(path);
        }
    }
    leaves.extend(items.iter().filter(|path| !roots.iter().any(|root| path.starts_with(root))).cloned());
    leaves.sort();
    leaves
}

/// The sizes measured so far, by path.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Sizes(BTreeMap<PathBuf, Leaf>);

impl Sizes {
    /// The paths at and below `path` that are measured, with their sizes.
    pub fn below<'a>(&'a self, path: &'a Path) -> impl Iterator<Item = (&'a PathBuf, &'a Size)> {
        self.0.range(path.to_path_buf()..).take_while(move |(at, _)| at.starts_with(path)).map(|(at, leaf)| (at, &leaf.size))
    }

    /// Only the paths of `leaves` stay among those `of` names.
    pub fn keep_only(&mut self, of: impl Fn(&Path) -> bool, leaves: &HashSet<&Path>) {
        self.0.retain(|path, _| !of(path) || leaves.contains(path.as_path()));
    }

    pub fn put(&mut self, measured: Vec<Measured>) {
        for Measured { path, size, stamp, at } in measured {
            self.0.insert(path, Leaf { size, stamp, at });
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = (&PathBuf, &Size)> {
        self.0.iter().map(|(path, leaf)| (path, &leaf.size))
    }

    /// Puts what [`again`] saw; the bytes it is less than was known.
    pub fn again(&mut self, seen: Vec<(PathBuf, Option<Measured>)>) -> u64 {
        let mut less = 0;
        for (path, now) in seen {
            let before = self.0.get(&path).map_or(0, |leaf| leaf.size.own);
            less += before.saturating_sub(now.as_ref().map_or(0, |now| now.size.own));
            match now {
                Some(now) => self.put(vec![now]),
                None => drop(self.0.remove(&path)),
            }
        }
        less
    }

    pub fn lessen(&mut self, path: &Path, bytes: u64) {
        if let Some(leaf) = self.0.get_mut(path) {
            leaf.size.own = leaf.size.own.saturating_sub(bytes);
        }
    }

    /// What is known of `path`, for [`measure_some`] to tell whether it still stands.
    pub fn known(&self, path: &Path) -> Option<((u64, u64), u64)> {
        self.0.get(path).map(|leaf| (leaf.stamp, leaf.at))
    }
}

pub struct Measured {
    path: PathBuf,
    size: Size,
    stamp: (u64, u64),
    at: u64,
}

/// A path to measure: what is known of it, and whether something works in it.
pub struct Due {
    pub path: PathBuf,
    pub known: Option<((u64, u64), u64)>,
    pub in_use: bool,
}

/// Measures from the end of `due`, for [`TURN`], those whose known size does not stand any more. `None` when `stop` fired.
pub fn measure_some(lane: &InLane<MaintenanceIo>, due: &mut Vec<Due>, now: SystemTime, stop: &CancellationToken) -> Option<Vec<Measured>> {
    let (began, mut measured) = (mixdog_rt::time::Instant::now(), Vec::new());
    while began.elapsed() < TURN {
        let Some(Due { path, known, in_use }) = due.pop() else { break };
        mixdog_rt::job_progress();
        let Ok(meta) = mixdog_fsio::symlink_metadata(lane, &path) else { continue };
        let stamp = stamp_of(&meta);
        let stands = if in_use { STANDS_IN_USE } else { STANDS };
        let standing = known.is_some_and(|(then, at)| then == stamp && (!meta.is_dir() || Duration::from_millis(millis(now).saturating_sub(at)) < stands));
        if !standing {
            measured.push(Measured { size: measure(lane, &path, stop)?, path, stamp, at: millis(now) });
        }
    }
    Some(measured)
}

/// Measures `paths` whatever is known of them; `None` for one that is gone. Without those `stop` left unmeasured.
pub fn again(lane: &InLane<MaintenanceIo>, paths: Vec<PathBuf>, now: SystemTime, stop: &CancellationToken) -> Vec<(PathBuf, Option<Measured>)> {
    let look = |path: PathBuf| match mixdog_fsio::symlink_metadata(lane, &path) {
        Ok(meta) => {
            let measured = Measured { size: measure(lane, &path, stop)?, path: path.clone(), stamp: stamp_of(&meta), at: millis(now) };
            Some((path, Some(measured)))
        }
        Err(error) => (error.kind() == std::io::ErrorKind::NotFound).then_some((path, None)),
    };
    paths.into_iter().filter_map(look).collect()
}
