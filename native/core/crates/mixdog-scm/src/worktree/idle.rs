//! Whether a checkout is idle and unused: when anything in it was last written, and who works in
//! it now. A folder's own time says nothing (deleting installed packages changes their parent's),
//! so only files count.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::path::Path;
use std::path::PathBuf;

use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;
use crate::repo::on_lane;
use crate::worktree::manager::Worktrees;
use crate::worktree::now_ms;
use crate::worktree::registry::WorktreeRecord;
use crate::worktree::trash;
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
    let Some(mounts) = trash::Mounts::below(root) else {
        found.unreadable = Some(String::new());
        return found;
    };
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
            if mounts.holds(&path, &meta) {
                found.unreadable = Some(rel(&path));
                return found;
            }
            if meta.is_dir() {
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

/// Whether the process is seen to work in `folder`, a real path, or to have something of it open or mapped; what the system does not
/// tell is not seen. In this order: what it lets go of in one way while it is asked it has in the next by then.
#[cfg(target_os = "linux")]
fn uses(pid: u32, folder: &Path) -> bool {
    let process = PathBuf::from(format!("/proc/{pid}"));
    let names = |link: PathBuf| std::fs::read_link(link).is_ok_and(|path| path.starts_with(folder));
    if names(process.join("cwd")) || std::fs::read_dir(process.join("fd")).is_ok_and(|files| files.flatten().any(|file| names(file.path()))) {
        return true;
    }
    let mut name = std::os::unix::ffi::OsStrExt::as_bytes(folder.as_os_str()).to_vec();
    name.push(b'/');
    std::fs::read(process.join("maps")).is_ok_and(|maps| maps.windows(name.len()).any(|part| part == name))
}

/// A process that is seen to use `folder`. One that cannot be looked into does not count: nearly every desktop runs some, and what is
/// written meanwhile shows when the folder is compared with its copy after it was moved.
#[cfg(target_os = "linux")]
pub(crate) fn writer_inside(folder: &Path) -> Option<String> {
    let folder = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    std::fs::read_dir("/proc").ok()?.flatten().find_map(|process| {
        let pid = process.file_name().to_str()?.parse().ok()?;
        mixdog_rt::job_progress();
        uses(pid, &folder).then(|| format!("process {pid}"))
    })
}

/// Has the system fill what it tells by.
#[cfg(target_os = "macos")]
fn told<T>(call: impl FnOnce(*mut libc::c_void, libc::c_int) -> libc::c_int) -> Option<T> {
    // SAFETY: every `T` asked for is plain data the call fills.
    let mut info: T = unsafe { std::mem::zeroed() };
    let size = libc::c_int::try_from(std::mem::size_of::<T>()).ok()?;
    (call((&raw mut info).cast(), size) == size).then_some(info)
}

/// Whether `node` is told to lie in `folder`, a real path. One without a path does not.
#[cfg(target_os = "macos")]
fn lies_in(node: &libc::vnode_info_path, folder: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: the path is a C string in a buffer of the struct.
    let bytes = unsafe { std::slice::from_raw_parts(node.vip_path.as_ptr().cast::<u8>(), std::mem::size_of_val(&node.vip_path)) };
    let path = bytes.split(|byte| *byte == 0).next().unwrap_or_default();
    Path::new(std::ffi::OsStr::from_bytes(path)).starts_with(folder)
}

/// Whether the process is seen to work in `folder`, a real path, or to have something of it open or mapped; what the system does not
/// tell is not seen. In this order: what it lets go of in one way while it is asked it has in the next by then.
#[cfg(target_os = "macos")]
fn uses(pid: libc::pid_t, folder: &Path) -> bool {
    /// `struct vnode_fdinfowithpath`: a `proc_fileinfo` of 24 bytes, then what the working folder is told by.
    #[repr(C)]
    struct OpenFile {
        _file: [u64; 3],
        node: libc::vnode_info_path,
    }
    /// `struct proc_regionwithpathinfo`: a `proc_regioninfo`, which ends with the address and size, then what its file is told by.
    #[repr(C)]
    struct Region {
        _region: [u64; 10],
        address: u64,
        size: u64,
        node: libc::vnode_info_path,
    }
    const PROC_PIDFDVNODEPATHINFO: libc::c_int = 2;
    const PROC_PIDREGIONPATHINFO: libc::c_int = 8;
    // SAFETY: `into` is `size` bytes long.
    let cwd = told::<libc::proc_vnodepathinfo>(|into, size| unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, into, size) });
    if cwd.is_some_and(|cwd| lies_in(&cwd.pvi_cdir, folder)) {
        return true;
    }
    // SAFETY: a null buffer only asks for the size.
    let size = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) };
    let empty = libc::proc_fdinfo { proc_fd: 0, proc_fdtype: 0 };
    let mut files = vec![empty; usize::try_from(size).unwrap_or(0) / std::mem::size_of::<libc::proc_fdinfo>() + 64];
    let room = libc::c_int::try_from(std::mem::size_of_val(files.as_slice())).unwrap_or(0);
    // SAFETY: the buffer is `room` bytes long.
    let filled = unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, files.as_mut_ptr().cast(), room) };
    files.truncate(usize::try_from(filled).unwrap_or(0) / std::mem::size_of::<libc::proc_fdinfo>());
    let open = files.iter().filter(|file| file.proc_fdtype == libc::PROX_FDTYPE_VNODE as u32).any(|file| {
        // SAFETY: `into` is `size` bytes long.
        let open = told::<OpenFile>(|into, size| unsafe { libc::proc_pidfdinfo(pid, file.proc_fd, PROC_PIDFDVNODEPATHINFO, into, size) });
        open.is_some_and(|open| lies_in(&open.node, folder))
    });
    if open {
        return true;
    }
    // Each answer is of the first region at the address or after it, and past the last one there is none.
    let mut at = 0;
    // SAFETY: `into` is `size` bytes long.
    while let Some(region) = told::<Region>(|into, size| unsafe { libc::proc_pidinfo(pid, PROC_PIDREGIONPATHINFO, at, into, size) }) {
        mixdog_rt::job_progress();
        if lies_in(&region.node, folder) {
            return true;
        }
        let Some(next) = region.address.checked_add(region.size).filter(|next| *next > at) else { break };
        at = next;
    }
    false
}

/// A process that is seen to use `folder`. One that cannot be looked into does not count: nearly every desktop runs some, and what is
/// written meanwhile shows when the folder is compared with its copy after it was moved.
#[cfg(target_os = "macos")]
pub(crate) fn writer_inside(folder: &Path) -> Option<String> {
    let folder = std::fs::canonicalize(folder).unwrap_or_else(|_| folder.to_path_buf());
    // SAFETY: a null buffer only asks for the number of processes.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let mut pids = vec![0 as libc::pid_t; usize::try_from(count).unwrap_or(0) + 64];
    let size = libc::c_int::try_from(std::mem::size_of_val(pids.as_slice())).unwrap_or(0);
    // SAFETY: the buffer is `size` bytes long.
    let filled = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
    pids.truncate(usize::try_from(filled).unwrap_or(0));
    // The kernel stands as process 0.
    pids.into_iter().filter(|pid| *pid > 0).find_map(|pid| {
        mixdog_rt::job_progress();
        uses(pid, &folder).then(|| format!("process {pid}"))
    })
}

/// Windows refuses to rename a folder any process has something of open.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn writer_inside(_: &Path) -> Option<String> {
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

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn a_process_seen_to_work_in_a_folder_or_to_have_a_file_of_it_open_or_mapped_keeps_it() {
        use std::os::fd::AsRawFd;
        let dir = real_tempdir();
        let folder = std::fs::canonicalize(dir.path()).unwrap();
        let (own, seen) = (std::process::id(), || writer_inside(&folder));
        std::fs::write(folder.join("mapped"), [0; 4096]).unwrap();
        assert_eq!(seen(), None);
        let file = std::fs::File::options().read(true).write(true).open(folder.join("mapped")).unwrap();
        assert_eq!(seen(), Some(format!("process {own}")), "open");
        // SAFETY: a new shared mapping of a file of that size, unmapped once below.
        let at = unsafe { libc::mmap(std::ptr::null_mut(), 4096, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, file.as_raw_fd(), 0) };
        assert_ne!(at, libc::MAP_FAILED);
        drop(file);
        assert_eq!(seen(), Some(format!("process {own}")), "mapped");
        // SAFETY: the mapping made above.
        unsafe { libc::munmap(at, 4096) };
        assert_eq!(seen(), None);
        let mut child = std::process::Command::new("sleep").arg("60").current_dir(&folder).spawn().unwrap();
        let worked_in = seen();
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!(worked_in, Some(format!("process {}", child.id())), "worked in");
        assert_eq!(seen(), None);
    }

    /// The system tells nobody but root of a program its user may run and not read.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_process_that_cannot_be_looked_into_keeps_no_folder_even_one_others_may_write() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path, mode: u32| std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        let dir = real_tempdir();
        let (program, folder) = (dir.path().join("sleep"), dir.path().join("co"));
        std::fs::copy("/bin/sleep", &program).unwrap();
        mode(&program, 0o111);
        std::fs::create_dir(&folder).unwrap();
        mode(&folder, 0o777);
        let mut child = std::process::Command::new(&program).arg("60").current_dir("/").spawn().unwrap();
        let (told, seen) = (std::fs::read_link(format!("/proc/{}/cwd", child.id())), writer_inside(&folder));
        child.kill().unwrap();
        child.wait().unwrap();
        // SAFETY: geteuid has no preconditions.
        assert!(told.is_err() || unsafe { libc::geteuid() } == 0);
        assert_eq!(seen, None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_vnode_that_stands_but_has_no_path_lies_in_no_folder() {
        // SAFETY: the struct is plain data.
        let mut node: libc::vnode_info_path = unsafe { std::mem::zeroed() };
        node.vip_vi.vi_stat.vst_nlink = 1;
        assert!(!lies_in(&node, Path::new("/")));
    }
}
