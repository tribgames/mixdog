//! The one way a folder of the data folder that is no longer needed goes, whoever decided that it does.

use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use mixdog_rt::CancellationToken;
use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;
use mixdog_statefile::Last;

use crate::localfs::mount_points;

/// The bytes the removal of this name frees: none of a link, or while the file has another name.
pub fn freed_by(meta: &std::fs::Metadata) -> u64 {
    if !meta.is_file() {
        return 0;
    }
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(meta) > 1 {
        return 0;
    }
    meta.len()
}

/// Whether something is mounted at or below `path` (real path); `true` when the mounts cannot be told.
pub fn mounted(mounts: Option<&[PathBuf]>, path: &Path) -> bool {
    mounts.is_none_or(|mounts| mounts.iter().any(|point| point.starts_with(path)))
}

/// Removes `dir`, a folder under `data` nobody uses, unless something is in it.
pub fn remove_if_empty(lane: &InLane<MaintenanceIo>, data: &Path, dir: &Path) {
    let last = Last { unused: true, unchanged: true, allowed: true };
    if mixdog_statefile::last_check(lane, &mixdog_statefile::kind_root(data, dir), dir, last).is_ok() {
        let _ = mixdog_fsio::remove_dir(lane, dir);
    }
}

/// Removes `dir`, a folder under `data`, and all it holds, if `last` and [`mixdog_statefile::last_check`] let it go; whether it
/// is gone. A link, `dir` itself included, is removed and what it leads to left alone; nothing is removed where something is
/// mounted below it. What cannot be removed is passed over and the rest goes.
pub fn remove_folder(lane: &InLane<MaintenanceIo>, data: &Path, dir: &Path, last: Last, stop: &CancellationToken, freed: &AtomicU64) -> bool {
    let unlink = |path: &Path| mixdog_fsio::remove_file(lane, path).or_else(|_| mixdog_fsio::remove_dir(lane, path)).is_ok();
    if let Err(why) = mixdog_statefile::last_check(lane, &mixdog_statefile::kind_root(data, dir), dir, last) {
        tracing::debug!(dir = %dir.display(), why, "a folder is left");
        return false;
    }
    if mixdog_fsio::is_symlink(lane, dir) {
        return unlink(dir);
    }
    let Ok(real) = mixdog_fsio::canonicalize(lane, dir) else { return false };
    if mounted(mount_points().as_deref(), &real) {
        return false;
    }
    // Each folder comes up twice: to remove what it holds, then, everything pushed after it done, to be removed itself, with
    // the bytes of its files that would not go one by one.
    let mut folders: Vec<(PathBuf, Option<u64>)> = vec![(real, None)];
    while let Some((path, visited)) = folders.pop() {
        mixdog_rt::job_progress();
        if stop.is_cancelled() {
            return false;
        }
        if let Some(refused) = visited {
            // Windows refuses a read-only file by itself, not as part of its folder; clearing the attribute would clear it on
            // the file's other hard links too.
            let removed = if cfg!(windows) { mixdog_fsio::remove_dir_all(lane, &path) } else { mixdog_fsio::remove_dir(lane, &path) };
            if removed.is_ok() {
                freed.fetch_add(refused, Ordering::Relaxed);
            }
            continue;
        }
        #[cfg(unix)]
        {
            // A read-only folder (a Go module cache) lets nothing in it go.
            use std::os::unix::fs::PermissionsExt;
            let _ = mixdog_fsio::set_permissions(lane, &path, std::fs::Permissions::from_mode(0o700));
        }
        let Ok(listed) = mixdog_fsio::read_dir(lane, &path) else { continue };
        let (mut below, mut refused) = (Vec::new(), 0u64);
        for entry in listed.flatten() {
            mixdog_rt::job_progress();
            if stop.is_cancelled() {
                return false;
            }
            let path = entry.path();
            let Ok(meta) = mixdog_fsio::symlink_metadata(lane, &path) else { continue };
            if meta.is_dir() {
                below.push((path, None));
            } else if unlink(&path) {
                freed.fetch_add(freed_by(&meta), Ordering::Relaxed);
            } else {
                refused = refused.saturating_add(freed_by(&meta));
            }
        }
        folders.push((path, Some(refused)));
        folders.append(&mut below);
    }
    matches!(mixdog_fsio::exists(lane, dir), Ok(false))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mount_below_a_folder_keeps_it() {
        let folder = Path::new("/data/scratch/s.1");
        let at = |points: &[&str]| mounted(Some(&points.iter().map(PathBuf::from).collect::<Vec<_>>()), folder);
        assert!(at(&["/", "/data/scratch/s.1/copy/project"]) && at(&["/data/scratch/s.1"]));
        assert!(!at(&["/", "/data", "/data/scratch/s.10"]));
        assert!(mounted(None, folder), "what cannot be told counts");
    }
}
