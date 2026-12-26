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
use mixdog_rt::time::Instant;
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

/// What is in folder `dir`, told by the folder itself without opening any of it: the folders, and the bytes its files take.
#[cfg(windows)]
fn told_by(lane: &InLane<MaintenanceIo>, dir: &Path) -> Option<(Vec<PathBuf>, u64)> {
    use std::os::windows::ffi::OsStringExt;
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Storage::FileSystem as fs;
    const UNITS: usize = 8 * 1024;
    let folder = mixdog_fsio::OpenOptions::new()
        .access_mode(fs::FILE_LIST_DIRECTORY)
        .share_mode(fs::FILE_SHARE_READ | fs::FILE_SHARE_WRITE | fs::FILE_SHARE_DELETE)
        .custom_flags(fs::FILE_FLAG_BACKUP_SEMANTICS | fs::FILE_FLAG_OPEN_REPARSE_POINT)
        .open(lane, dir)
        .ok()?;
    let (mut folders, mut bytes, mut told) = (Vec::new(), 0u64, vec![0u64; UNITS]);
    let size = u32::try_from(UNITS * size_of::<u64>()).ok()?;
    loop {
        // SAFETY: the handle is open for the call, and `told` is a buffer of the size told, aligned as the entries are.
        let read = unsafe { fs::GetFileInformationByHandleEx(folder.as_raw_handle(), fs::FileFullDirectoryInfo, told.as_mut_ptr().cast(), size) };
        if read == 0 {
            return Some((folders, bytes));
        }
        mixdog_rt::job_progress();
        let mut at = told.as_ptr().cast::<u8>();
        loop {
            let entry = at.cast::<fs::FILE_FULL_DIR_INFO>();
            // SAFETY: the system filled the buffer with entries, each at the offset the one before states and aligned to 8, its
            // name of the stated length behind it.
            let (next, attributes, allocated, name) = unsafe {
                let length = (*entry).FileNameLength as usize / size_of::<u16>();
                let name = std::slice::from_raw_parts(std::ptr::addr_of!((*entry).FileName).cast::<u16>(), length);
                ((*entry).NextEntryOffset as usize, (*entry).FileAttributes, (*entry).AllocationSize, name)
            };
            if attributes & fs::FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                // A link leads elsewhere.
            } else if attributes & fs::FILE_ATTRIBUTE_DIRECTORY == 0 {
                bytes += u64::try_from(allocated).unwrap_or(0);
            } else if name != [u16::from(b'.')] && name != [u16::from(b'.'); 2] {
                folders.push(dir.join(std::ffi::OsString::from_wide(name)));
            }
            if next == 0 {
                break;
            }
            // SAFETY: the next entry begins this far on, within the buffer.
            at = unsafe { at.add(next) };
        }
    }
}

enum Next {
    Folder(PathBuf),
    File(PathBuf, std::fs::Metadata),
}

/// The measuring of one path and all below it, which goes on where the last turn ended.
pub struct Walk {
    stamp: (u64, u64),
    due: Vec<Next>,
    own: u64,
    linked: HashMap<(u64, u64), (u64, u64, u64)>,
}

impl Walk {
    fn new(lane: &InLane<MaintenanceIo>, path: &Path, meta: std::fs::Metadata) -> Self {
        // The real path, which on Windows reaches below the path limit; the path itself may be a link.
        let real = path.parent().and_then(|parent| Some(mixdog_fsio::canonicalize(lane, parent).ok()?.join(path.file_name()?)));
        let mut walk = Self { stamp: stamp_of(&meta), due: Vec::new(), own: 0, linked: HashMap::new() };
        walk.meet(real.unwrap_or_else(|| path.to_path_buf()), meta);
        walk
    }

    fn meet(&mut self, path: PathBuf, meta: std::fs::Metadata) {
        if meta.is_dir() {
            self.due.push(Next::Folder(path));
        } else if meta.is_file() {
            self.due.push(Next::File(path, meta));
        }
    }

    /// Goes on until `until`; whether all of it is measured. What cannot be read is passed over. The files of a `single` place
    /// have one name each, so nothing asks how many they have.
    fn goes_on(&mut self, lane: &InLane<MaintenanceIo>, single: bool, until: Instant, stop: &CancellationToken) -> bool {
        while let Some(next) = self.due.pop() {
            mixdog_rt::job_progress();
            if stop.is_cancelled() || Instant::now() >= until {
                self.due.push(next);
                return false;
            }
            match next {
                #[cfg(windows)]
                Next::Folder(path) if single => {
                    if let Some((folders, bytes)) = told_by(lane, &path) {
                        self.own += bytes;
                        self.due.extend(folders.into_iter().map(Next::Folder));
                    }
                }
                Next::Folder(path) => {
                    for entry in mixdog_fsio::read_dir(lane, &path).into_iter().flatten().flatten() {
                        if let Ok(meta) = entry.metadata(lane) {
                            self.meet(entry.path(), meta);
                        }
                    }
                }
                Next::File(path, meta) => {
                    let Some((bytes, names, id)) = facts(lane, &path, &meta) else { continue };
                    if names < 2 || single {
                        self.own += bytes;
                    } else {
                        self.linked.entry(id).or_insert((bytes, names, 0)).2 += 1;
                    }
                }
            }
        }
        true
    }

    fn size(self) -> Size {
        let mut size = Size { own: self.own, linked: Vec::new() };
        for ((volume, number), (bytes, names, seen)) in self.linked {
            if seen >= names {
                size.own += bytes;
            } else {
                size.linked.push((volume, number, bytes));
            }
        }
        size.linked.sort_unstable();
        size
    }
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

    /// Puts what was measured, and takes out what is gone; the bytes it is less than was known.
    pub fn put(&mut self, measured: Vec<Measured>) -> u64 {
        let mut less = 0;
        for Measured { path, now } in measured {
            let before = self.0.get(&path).map_or(0, |leaf| leaf.size.own);
            less += before.saturating_sub(now.as_ref().map_or(0, |now| now.size.own));
            match now {
                Some(now) => drop(self.0.insert(path, now)),
                None => drop(self.0.remove(&path)),
            }
        }
        less
    }

    pub fn iter(&self) -> impl Iterator<Item = (&PathBuf, &Size)> {
        self.0.iter().map(|(path, leaf)| (path, &leaf.size))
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

/// A path as it was measured; without a size when it is gone.
pub struct Measured {
    path: PathBuf,
    now: Option<Leaf>,
}

/// A path to measure.
pub struct Due {
    pub path: PathBuf,
    /// What is known of it, where that may stand.
    pub known: Option<((u64, u64), u64)>,
    /// Something works in it.
    pub in_use: bool,
    /// No file in it has another name anywhere.
    pub single: bool,
    /// How far an earlier turn came.
    pub walk: Option<Walk>,
}

/// Measures from the end of `due`, for [`TURN`], those whose known size does not stand any more; one that takes longer stays in
/// it and goes on in the next turn. `None` when `stop` fired.
pub fn measure_some(lane: &InLane<MaintenanceIo>, due: &mut Vec<Due>, now: SystemTime, stop: &CancellationToken) -> Option<Vec<Measured>> {
    let (until, mut measured) = (Instant::now() + TURN, Vec::new());
    while Instant::now() < until {
        let Some(mut one) = due.pop() else { break };
        mixdog_rt::job_progress();
        let mut walk = match one.walk.take() {
            Some(walk) => walk,
            None => {
                let meta = match mixdog_fsio::symlink_metadata(lane, &one.path) {
                    Ok(meta) => meta,
                    Err(error) => {
                        if error.kind() == std::io::ErrorKind::NotFound {
                            measured.push(Measured { path: one.path, now: None });
                        }
                        continue;
                    }
                };
                let stands = if one.in_use { STANDS_IN_USE } else { STANDS };
                let fresh = |at: u64| !meta.is_dir() || Duration::from_millis(millis(now).saturating_sub(at)) < stands;
                if one.known.is_some_and(|(then, at)| then == stamp_of(&meta) && fresh(at)) {
                    continue;
                }
                Walk::new(lane, &one.path, meta)
            }
        };
        if walk.goes_on(lane, one.single, until, stop) {
            let stamp = walk.stamp;
            measured.push(Measured { path: one.path, now: Some(Leaf { size: walk.size(), stamp, at: millis(now) }) });
        } else {
            one.walk = Some(walk);
            due.push(one);
        }
        if stop.is_cancelled() {
            return None;
        }
    }
    Some(measured)
}
