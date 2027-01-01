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

/// Whether the system tells no more of a process or of something it held because that is gone.
#[cfg(target_os = "linux")]
fn is_over(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH)
}

/// Whether the process works in `folder`, a real path, or has something of it open or mapped. In this order: what it lets go of in one
/// way while it is asked it has in the next by then.
#[cfg(target_os = "linux")]
fn uses(pid: u32, folder: &Path) -> std::io::Result<bool> {
    let process = PathBuf::from(format!("/proc/{pid}"));
    if std::fs::read_link(process.join("cwd"))?.starts_with(folder) {
        return Ok(true);
    }
    for file in std::fs::read_dir(process.join("fd"))? {
        match std::fs::read_link(file?.path()) {
            Ok(path) if path.starts_with(folder) => return Ok(true),
            Err(error) if !is_over(&error) => return Err(error),
            _ => {}
        }
    }
    let (maps, mut name) = (std::fs::read(process.join("maps"))?, std::os::unix::ffi::OsStrExt::as_bytes(folder.as_os_str()).to_vec());
    name.push(b'/');
    Ok(maps.windows(name.len()).any(|part| part == name))
}

/// Who may still write into `folder`, by what the system tells of every process: it works there, has something of it open or mapped, or
/// could not be looked into. Of root's only what can be read counts, as it always has some nobody else may look into. Another user's
/// that cannot be looked into counts unless nothing in the folder lets others write.
#[cfg(target_os = "linux")]
pub(crate) fn writer_inside(folder: &Path) -> Option<String> {
    let Ok(folder) = std::fs::canonicalize(folder) else { return Some("the folder cannot be looked at".into()) };
    let user = |process: &Path| {
        let status = std::fs::read_to_string(process.join("status")).ok()?;
        status.lines().find_map(|line| line.strip_prefix("Uid:"))?.split_whitespace().nth(1)?.parse::<u32>().ok()
    };
    // Mounted so that it hides other users' processes, it tells nothing of them.
    let (Ok(processes), true) = (std::fs::read_dir("/proc"), Path::new("/proc/1").exists()) else { return Some("processes cannot be listed".into()) };
    // SAFETY: geteuid has no preconditions.
    let (own, mut unknown) = (unsafe { libc::geteuid() }, None);
    for process in processes {
        let Ok(process) = process else { return Some("processes cannot be listed".into()) };
        let Ok(pid) = process.file_name().to_string_lossy().parse::<u32>() else { continue };
        let path = process.path();
        mixdog_rt::job_progress();
        match uses(pid, &folder) {
            Ok(true) => return Some(format!("process {pid}")),
            Ok(false) => {}
            Err(error) if is_over(&error) || !path.exists() => {}
            Err(_) => match user(&path) {
                Some(0) => {}
                Some(user) if user != own => unknown = Some(pid),
                _ => return Some(format!("process {pid}, which cannot be looked into")),
            },
        }
    }
    unknown.filter(|_| lets_others_write(&folder)).map(|pid| format!("process {pid} of another user"))
}

/// What the system answers a question about a process: how many bytes it filled. None without an error is an answer too, and only what
/// this call set is its error.
#[cfg(target_os = "macos")]
fn asked(call: impl FnOnce() -> libc::c_int) -> std::io::Result<libc::c_int> {
    // SAFETY: the address of this thread's own errno.
    unsafe { *libc::__error() = 0 };
    let filled = call();
    let error = std::io::Error::last_os_error();
    if filled <= 0 && error.raw_os_error() != Some(0) { Err(error) } else { Ok(filled) }
}

/// Has the system fill what it tells by.
#[cfg(target_os = "macos")]
fn told<T>(call: impl FnOnce(*mut libc::c_void, libc::c_int) -> libc::c_int) -> std::io::Result<T> {
    // SAFETY: every `T` asked for is plain data the call fills.
    let mut info: T = unsafe { std::mem::zeroed() };
    let size = libc::c_int::try_from(std::mem::size_of::<T>()).map_err(std::io::Error::other)?;
    let filled = asked(|| call((&raw mut info).cast(), size))?;
    if filled == size { Ok(info) } else { Err(std::io::Error::other("an answer of another size")) }
}

/// Whether `node` lies in `folder`, a real path. One that stands but whose path the system does not tell may.
#[cfg(target_os = "macos")]
fn lies_in(node: &libc::vnode_info_path, folder: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    // SAFETY: the path is a C string in a buffer of the struct.
    let bytes = unsafe { std::slice::from_raw_parts(node.vip_path.as_ptr().cast::<u8>(), std::mem::size_of_val(&node.vip_path)) };
    let path = bytes.split(|byte| *byte == 0).next().unwrap_or_default();
    if path.is_empty() { node.vip_vi.vi_stat.vst_nlink > 0 } else { Path::new(std::ffi::OsStr::from_bytes(path)).starts_with(folder) }
}

#[cfg(target_os = "macos")]
fn is_over(error: &std::io::Error) -> bool {
    error.raw_os_error() == Some(libc::ESRCH)
}

/// Whether the process works in `folder`, a real path, or has something of it open or mapped. In this order: what it lets go of in one
/// way while it is asked it has in the next by then.
#[cfg(target_os = "macos")]
fn uses(pid: libc::pid_t, folder: &Path) -> std::io::Result<bool> {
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
    let cwd = told::<libc::proc_vnodepathinfo>(|into, size| unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDVNODEPATHINFO, 0, into, size) })?;
    if lies_in(&cwd.pvi_cdir, folder) {
        return Ok(true);
    }
    // SAFETY: a null buffer only asks for the size.
    let size = asked(|| unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0) })?;
    let empty = libc::proc_fdinfo { proc_fd: 0, proc_fdtype: 0 };
    let mut files = vec![empty; usize::try_from(size).unwrap_or(0) / std::mem::size_of::<libc::proc_fdinfo>() + 64];
    let room = libc::c_int::try_from(std::mem::size_of_val(files.as_slice())).map_err(std::io::Error::other)?;
    // SAFETY: the buffer is `room` bytes long.
    let filled = asked(|| unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, files.as_mut_ptr().cast(), room) })?;
    if filled == room {
        return Err(std::io::Error::other("more files than were counted"));
    }
    files.truncate(usize::try_from(filled).unwrap_or(0) / std::mem::size_of::<libc::proc_fdinfo>());
    for file in files.iter().filter(|file| file.proc_fdtype == libc::PROX_FDTYPE_VNODE as u32) {
        // SAFETY: `into` is `size` bytes long.
        match told::<OpenFile>(|into, size| unsafe { libc::proc_pidfdinfo(pid, file.proc_fd, PROC_PIDFDVNODEPATHINFO, into, size) }) {
            Ok(open) if lies_in(&open.node, folder) => return Ok(true),
            Ok(_) => {}
            // Closed since, or a file that has no name any more.
            Err(error) if matches!(error.raw_os_error(), Some(libc::EBADF | libc::ENOENT)) => {}
            Err(error) => return Err(error),
        }
    }
    // Each answer is of the first region at the address or after it, and past the last one there is none.
    let mut at = 0;
    loop {
        mixdog_rt::job_progress();
        // SAFETY: `into` is `size` bytes long.
        let answer = told::<Region>(|into, size| unsafe { libc::proc_pidinfo(pid, PROC_PIDREGIONPATHINFO, at, into, size) });
        let region = match answer {
            Err(error) if at > 0 && error.raw_os_error() == Some(libc::EINVAL) => return Ok(false),
            region => region?,
        };
        if lies_in(&region.node, folder) {
            return Ok(true);
        }
        let next = region.address.checked_add(region.size).filter(|next| *next > at);
        at = next.ok_or_else(|| std::io::Error::other("the regions of its memory cannot be told"))?;
    }
}

#[cfg(target_os = "macos")]
pub(crate) fn writer_inside(folder: &Path) -> Option<String> {
    let Ok(folder) = std::fs::canonicalize(folder) else { return Some("the folder cannot be looked at".into()) };
    // SAFETY: a null buffer only asks for the number of processes.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    let mut pids = vec![0 as libc::pid_t; usize::try_from(count).unwrap_or(0) + 64];
    let size = libc::c_int::try_from(std::mem::size_of_val(pids.as_slice())).unwrap_or(0);
    // SAFETY: the buffer is `size` bytes long.
    let filled = usize::try_from(unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) }).unwrap_or(0);
    if count <= 0 || filled == 0 || filled >= pids.len() {
        return Some("processes cannot be listed".into());
    }
    pids.truncate(filled);
    // SAFETY: geteuid has no preconditions.
    let (own, mut unknown) = (unsafe { libc::geteuid() }, None);
    for pid in pids.into_iter().filter(|pid| *pid > 0) {
        mixdog_rt::job_progress();
        match uses(pid, &folder) {
            Ok(true) => return Some(format!("process {pid}")),
            Ok(false) => {}
            Err(error) if is_over(&error) => {}
            // SAFETY: `into` is `size` bytes long.
            Err(_) => match told::<libc::proc_bsdshortinfo>(|into, size| unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDT_SHORTBSDINFO, 0, into, size) }) {
                Err(error) if is_over(&error) => {}
                Ok(info) if info.pbsi_uid == 0 => {}
                Ok(info) if info.pbsi_uid != own => unknown = Some(pid),
                _ => return Some(format!("process {pid}, which cannot be looked into")),
            },
        }
    }
    unknown.filter(|_| lets_others_write(&folder)).map(|pid| format!("process {pid} of another user"))
}

/// Windows refuses to rename a folder any process has something of open.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub(crate) fn writer_inside(_: &Path) -> Option<String> {
    None
}

/// Whether the system keeps an access list for `path`; whom that lets write is not looked into, and what cannot be read counts.
#[cfg(target_os = "macos")]
fn has_access_list(path: &Path) -> bool {
    unsafe extern "C" {
        fn acl_get_link_np(path: *const libc::c_char, kind: libc::c_int) -> *mut libc::c_void;
        fn acl_free(list: *mut libc::c_void) -> libc::c_int;
    }
    const ACL_TYPE_EXTENDED: libc::c_int = 0x100;
    let Ok(path) = std::ffi::CString::new(std::os::unix::ffi::OsStrExt::as_bytes(path.as_os_str())) else { return true };
    // SAFETY: the path is a C string; a list that is given is freed once.
    unsafe {
        let list = acl_get_link_np(path.as_ptr(), ACL_TYPE_EXTENDED);
        if list.is_null() {
            return std::io::Error::last_os_error().raw_os_error() != Some(libc::ENOENT);
        }
        acl_free(list);
    }
    true
}

/// A list that lets anybody else write shows in the mode there: the group's bits are then the most it grants.
#[cfg(target_os = "linux")]
fn has_access_list(_: &Path) -> bool {
    false
}

/// Whether another user may write something in `folder`: it is theirs, or its mode or access list lets them; what cannot be read counts.
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn lets_others_write(folder: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no preconditions.
    let (own, mut due) = (unsafe { libc::geteuid() }, vec![folder.to_path_buf()]);
    while let Some(path) = due.pop() {
        mixdog_rt::job_progress();
        let Ok(meta) = std::fs::symlink_metadata(&path) else { return true };
        if meta.uid() != own {
            return true;
        }
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.mode() & 0o022 != 0 || has_access_list(&path) {
            return true;
        }
        if meta.is_dir() {
            let Ok(rows) = std::fs::read_dir(&path) else { return true };
            for row in rows {
                let Ok(row) = row else { return true };
                due.push(row.path());
            }
        }
    }
    false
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
    fn a_file_mapped_into_memory_is_in_use_without_an_open_descriptor() {
        use std::os::fd::AsRawFd;
        let dir = real_tempdir();
        let folder = std::fs::canonicalize(dir.path()).unwrap();
        let own = std::process::id().try_into().unwrap();
        std::fs::write(folder.join("mapped"), [0; 4096]).unwrap();
        assert!(!uses(own, &folder).unwrap());
        let file = std::fs::File::options().read(true).write(true).open(folder.join("mapped")).unwrap();
        // SAFETY: a new shared mapping of a file of that size, unmapped once below.
        let at = unsafe { libc::mmap(std::ptr::null_mut(), 4096, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, file.as_raw_fd(), 0) };
        assert_ne!(at, libc::MAP_FAILED);
        drop(file);
        assert!(uses(own, &folder).unwrap());
        assert!(writer_inside(&folder).is_some());
        // SAFETY: the mapping made above.
        unsafe { libc::munmap(at, 4096) };
        assert!(!uses(own, &folder).unwrap());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn nothing_filled_is_no_error_of_an_earlier_call() {
        let gone = || {
            // SAFETY: the address of this thread's own errno.
            unsafe { *libc::__error() = libc::ESRCH };
            0
        };
        assert!(is_over(&asked(gone).unwrap_err()));
        gone();
        assert_eq!(asked(|| 0).unwrap(), 0);
        gone();
        assert!(!is_over(&told::<u64>(|_, _| 0).unwrap_err()));
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn others_write_what_is_theirs_or_what_its_mode_or_access_list_lets_them() {
        use std::os::unix::fs::PermissionsExt;
        let dir = real_tempdir();
        let file = dir.path().join("file");
        std::fs::write(&file, "mine").unwrap();
        let mode = |mode: u32| std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
        mode(0o644);
        assert!(!lets_others_write(dir.path()));
        mode(0o664);
        assert!(lets_others_write(dir.path()));
        mode(0o644);
        #[cfg(target_os = "macos")]
        {
            assert!(std::process::Command::new("chmod").args(["+a", "everyone allow write"]).arg(&file).status().unwrap().success());
            assert!(lets_others_write(dir.path()));
        }
        // SAFETY: geteuid has no preconditions.
        if unsafe { libc::geteuid() } != 0 {
            assert!(lets_others_write(Path::new("/bin/sh")), "root's");
        }
    }
}
