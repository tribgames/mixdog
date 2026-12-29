//! Whether a checkout is idle and unused: when anything in it was last written, and who works in
//! it now. A folder's own time says nothing (deleting installed packages changes their parent's),
//! so only files count.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::path::Path;
use std::path::PathBuf;

use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;
use crate::repo::on_lane;
use crate::worktree::include;
use crate::worktree::manager::Worktrees;
use crate::worktree::now_ms;
use crate::worktree::registry::WorktreeRecord;
use crate::worktree::trash::RETRIES;
use crate::worktree::trash::RETRY_DELAY;

const DAY_MS: i64 = 24 * 60 * 60_000;

/// What a walk of a folder found. Links are not followed.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Survey {
    /// The newest write of a file, epoch milliseconds.
    pub newest: i64,
    pub bytes: u64,
    /// A repository of its own inside the folder.
    pub nested: Option<String>,
    /// A folder that could not be read: what it holds is unknown.
    pub unreadable: Option<String>,
}

fn written_at(meta: &std::fs::Metadata) -> i64 {
    meta.modified().ok().and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |at| at.as_millis() as i64)
}

/// Walks `root`; it stops at the first nested repository, unreadable folder or write after `before`.
pub(crate) fn survey(root: &Path, before: i64) -> Survey {
    let mut found = Survey::default();
    // Unpacked archives can carry a time that has not come yet; it says nothing about use.
    let latest = now_ms() + DAY_MS;
    let rel = |path: &Path| path.strip_prefix(root).unwrap_or(path).to_string_lossy().replace('\\', "/");
    let mut pending = vec![root.to_path_buf()];
    while let Some(dir) = pending.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            found.unreadable = Some(rel(&dir));
            return found;
        };
        for entry in entries {
            mixdog_rt::job_progress();
            let Some((path, meta)) = entry.ok().and_then(|entry| entry.metadata().ok().map(|meta| (entry.path(), meta))) else {
                found.unreadable = Some(rel(&dir));
                return found;
            };
            if path.file_name().is_some_and(|name| name.eq_ignore_ascii_case(".git")) {
                if dir == root {
                    continue;
                }
                found.nested = Some(rel(&dir));
                return found;
            }
            if meta.file_type().is_symlink() {
                continue;
            }
            if meta.is_dir() {
                if include::is_junction(&meta) {
                    found.unreadable = Some(rel(&path));
                    return found;
                }
                pending.push(path);
                continue;
            }
            found.bytes += meta.len();
            let at = written_at(&meta);
            if at <= latest {
                found.newest = found.newest.max(at);
            }
            if found.newest > before {
                return found;
            }
        }
    }
    found
}

/// When git last moved the checkout's HEAD or wrote its index. The log is as old as its last entry: `git gc` writes the logs of every
/// worktree anew.
pub(crate) fn admin_written(git_dir: &Path) -> i64 {
    let written = |name: &str| std::fs::metadata(git_dir.join(name)).map_or(0, |meta| written_at(&meta));
    let logged = std::fs::read(git_dir.join("logs/HEAD")).ok().and_then(|log| logged_at(&log)).unwrap_or(0);
    written("HEAD").max(written("index")).max(logged.min(written("logs/HEAD")))
}

/// The time of the last entry of a reflog: `<old> <new> <name> <<email>> <seconds> <zone>\t<message>`.
fn logged_at(log: &[u8]) -> Option<i64> {
    let last = log.split(|byte| *byte == b'\n').rfind(|line| !line.is_empty())?;
    let who = String::from_utf8_lossy(last.split(|byte| *byte == b'\t').next()?).into_owned();
    who.rsplit(' ').nth(1)?.parse::<i64>().ok()?.checked_mul(1000)
}

/// Who works in a checkout, as the session layer knows it: turns, jobs, commands and terminals.
#[async_trait::async_trait]
pub trait FolderUsers: Send + Sync {
    /// Keeps new work out of `folder` until the answer is dropped (it waits meanwhile), or refuses
    /// with `WORKTREE_BUSY_JOBS` while something already runs there. `by_user`: the user asked for the removal, which closes the
    /// terminals that stand idle there, so they do not refuse it.
    async fn hold(&self, folder: &Path, by_user: bool) -> Result<Box<dyn Send>, ScmFailure>;
}

/// The processes of this machine whose working folder is in `folder`, where the system does not
/// itself refuse to move a folder in use. One of another user cannot be read and does not count.
#[cfg(target_os = "linux")]
fn process_inside(folder: &Path) -> Option<u32> {
    let folder = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    std::fs::read_dir("/proc").ok()?.flatten().find_map(|entry| {
        let pid: u32 = entry.file_name().to_str()?.parse().ok()?;
        std::fs::read_link(entry.path().join("cwd")).ok().filter(|cwd| cwd.starts_with(&folder)).map(|_| pid)
    })
}

#[cfg(target_os = "macos")]
fn process_inside(folder: &Path) -> Option<u32> {
    use std::os::unix::ffi::OsStrExt;
    let folder = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    // SAFETY: a null buffer only asks for the number of processes.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let mut pids = vec![0 as libc::pid_t; usize::try_from(count).unwrap_or(0) + 64];
    let size = libc::c_int::try_from(std::mem::size_of_val(pids.as_slice())).ok()?;
    // SAFETY: the buffer is `size` bytes long.
    let filled = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
    pids.truncate(usize::try_from(filled).unwrap_or(0));
    pids.into_iter().find_map(|pid| {
        // SAFETY: the struct is plain data the call fills.
        let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
        let length = libc::c_int::try_from(std::mem::size_of::<libc::proc_vnodepathinfo>()).ok()?;
        // SAFETY: `info` is `length` bytes long.
        let read = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, (&raw mut info).cast(), length) };
        if read != length {
            return None;
        }
        // SAFETY: the path is a C string in a buffer of the struct.
        let bytes = unsafe { std::slice::from_raw_parts(info.pvi_cdir.vip_path.as_ptr().cast::<u8>(), std::mem::size_of_val(&info.pvi_cdir.vip_path)) };
        let end = bytes.iter().position(|byte| *byte == 0)?;
        let cwd = Path::new(std::ffi::OsStr::from_bytes(&bytes[..end]));
        (end > 0 && cwd.starts_with(&folder)).then(|| u32::try_from(pid).ok()).flatten()
    })
}

/// Windows refuses to rename a folder any process has open or works in.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn process_inside(_: &Path) -> Option<u32> {
    None
}

impl Worktrees {
    /// What the checkout holds and when it was last written, HEAD and index included.
    pub(crate) async fn survey_checkout(&self, record: &WorktreeRecord, before: i64, cancel: &CancellationToken) -> Result<Survey, ScmFailure> {
        let path = PathBuf::from(&record.path);
        let git_dir = self.scm().open(&path, cancel).await?.identity.git_dir.clone();
        on_lane(self.scm().lane, cancel, move || {
            let written = admin_written(&git_dir);
            if written > before {
                return Survey { newest: written, ..Survey::default() };
            }
            let mut found = survey(&path, before);
            found.newest = found.newest.max(written);
            found
        })
        .await
    }

    pub(crate) async fn survey_folder(&self, folder: PathBuf, before: i64, cancel: &CancellationToken) -> Result<Survey, ScmFailure> {
        on_lane(self.scm().lane, cancel, move || survey(&folder, before)).await
    }

    /// A process whose working folder is in the checkout.
    pub(crate) async fn process_in(&self, record: &WorktreeRecord, cancel: &CancellationToken) -> Result<Option<u32>, ScmFailure> {
        let path = PathBuf::from(&record.path);
        on_lane(self.scm().lane, cancel, move || process_inside(&path)).await
    }

    /// Whether no process works in the checkout once its terminals were told to close: a shell takes a moment to end.
    pub(crate) async fn left_alone(&self, record: &WorktreeRecord, cancel: &CancellationToken) -> Result<bool, ScmFailure> {
        for _ in 0..RETRIES {
            if self.process_in(record, cancel).await?.is_none() {
                return Ok(true);
            }
            mixdog_rt::time::sleep(RETRY_DELAY).await;
        }
        Ok(self.process_in(record, cancel).await?.is_none())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::golden_tests::link_dir;
    use crate::golden_tests::real_tempdir;

    fn age(path: &Path, at: i64) {
        let time = std::time::UNIX_EPOCH + std::time::Duration::from_millis(at as u64);
        std::fs::File::options().write(true).open(path).unwrap().set_modified(time).unwrap();
    }

    #[test]
    fn a_survey_reads_files_only_and_names_nested_repositories() {
        let dir = real_tempdir();
        let root = dir.path().join("co");
        std::fs::create_dir_all(root.join("sub/deep")).unwrap();
        std::fs::write(root.join(".git"), "gitdir: x").unwrap();
        std::fs::write(root.join("sub/old.txt"), "123").unwrap();
        age(&root.join("sub/old.txt"), 5_000);
        // The folders are as new as the test, the file is not; what a link names is not read.
        let elsewhere = dir.path().join("elsewhere");
        std::fs::create_dir_all(elsewhere.join("repo/.git")).unwrap();
        link_dir(&elsewhere, &root.join("sub").join("link"));
        assert_eq!(survey(&root, i64::MAX), Survey { newest: 5_000, bytes: 3, nested: None, unreadable: None });
        std::fs::write(root.join("sub/deep/.git"), "gitdir: y").unwrap();
        assert_eq!(survey(&root, i64::MAX).nested.as_deref(), Some("sub/deep"));
    }
}
