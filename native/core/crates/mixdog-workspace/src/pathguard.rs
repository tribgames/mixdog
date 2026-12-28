#![allow(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "blocking file bodies run only as lane jobs (lanes::run_fallible); the service never calls them on an async thread"
)]
//! Traversal- and symlink-guarded project paths (port of `projectEntryPathIn`).

use std::io;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;

use crate::error::WsError;
use crate::error::WsResult;

/// Case-folded on Windows, where paths compare case-insensitively.
pub fn comparable(path: &Path) -> PathBuf {
    if cfg!(windows) { PathBuf::from(path.to_string_lossy().to_lowercase()) } else { path.to_path_buf() }
}

/// `path` is `root` or under it, component-wise.
pub fn is_within(root: &Path, path: &Path) -> bool {
    comparable(path).starts_with(comparable(root))
}

/// Resolves `.` and `..` without touching the disk.
pub fn lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// `path` with its nearest existing ancestor resolved ([`canonical`]) and the rest appended; `path` itself when nothing resolves.
/// macOS' file events name resolved paths (`/private/var/…` for a watch on `/var/…`).
pub fn resolved(path: &Path) -> PathBuf {
    path.ancestors()
        .find_map(|ancestor| {
            let real = canonical(ancestor).ok()?;
            let rest = path.strip_prefix(ancestor).ok()?;
            Some(if rest.as_os_str().is_empty() { real } else { real.join(rest) })
        })
        .unwrap_or_else(|| path.to_path_buf())
}

/// The folder `path` names as the OS resolves it ([`canonical`]): what a file watcher's backend is given to open a watch and
/// again to close it, with no link, `.` or `..` in it. One folder has one such spelling however it is named.
///
/// `..` after a component that does not exist is the OS's answer, never a lexical one, so a watch opens exactly where the path
/// leads: on Unix the path does not resolve and this is its error (`/b/core/../js` without `core` is no folder, though `/b/js`
/// is one); Windows applies `.` and `..` to the text of a path before it looks anything up, and resolves it.
///
/// notify 8.2.1's FSEvents backend walks a path it cannot reach up to its first reachable ancestor one component at a time
/// (`fsevent::path_to_cfstring_ref`, in every watch and unwatch), and CoreFoundation answers the parent of `..` or `.` by
/// appending `../`: once the folder before them is gone no longer spelling is reachable either, and the walk never ends while
/// its URL grows. Without them it ends at the root.
pub fn dotless(path: &Path) -> io::Result<PathBuf> {
    let plain: PathBuf = path.components().collect();
    match canonical(&plain) {
        // A Windows volume whose driver does not name the final path of a folder that is there: the text, as Windows reads it.
        Err(_) if cfg!(windows) && std::fs::metadata(&plain).is_ok() => std::path::absolute(&plain),
        answer => answer,
    }
}

/// Whether a step of `path`, as it is written, is `.` or `..`.
pub fn has_dot_step(path: &Path) -> bool {
    path.to_string_lossy().split(std::path::is_separator).any(|step| step == "." || step == "..")
}

/// `path` as a file watcher's backend is given it, to open a watch and again to close it: itself when it has no `.` or `..` step,
/// else as the OS resolves it ([`dotless`]).
pub fn without_dot_steps(path: &Path) -> io::Result<PathBuf> {
    if has_dot_step(path) { dotless(path) } else { Ok(path.to_path_buf()) }
}

/// `fs::canonicalize` without the Windows verbatim prefix.
pub fn canonical(path: &Path) -> io::Result<PathBuf> {
    let real = std::fs::canonicalize(path)?;
    Ok(strip_verbatim(real))
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    if let Some(rest) = text.strip_prefix(r"\\?\")
        && rest.as_bytes().get(1) == Some(&b':')
    {
        return PathBuf::from(rest);
    }
    path
}

/// The share in what Windows says a drive letter stands for: `\Device\<redirector>\;P:<logon>\server\share` for a mapped drive,
/// `\??\UNC\server\share` for a folder `subst` put on a letter. A local volume has none.
#[cfg(any(windows, test))]
fn share_of_device(device: &str) -> Option<String> {
    if let Some(share) = device.strip_prefix(r"\??\UNC\") {
        return Some(format!(r"\\{share}"));
    }
    // The redirector's own parts (`;P:<logon>`) stand between its name and the server.
    let (_, mut share) = device.strip_prefix(r"\Device\")?.split_once('\\').filter(|(_, rest)| rest.starts_with(';'))?;
    while share.starts_with(';') {
        share = share.split_once('\\')?.1;
    }
    Some(format!(r"\\{share}"))
}

/// A test's mapped drive: no real one is made.
#[cfg(any(test, feature = "test-support"))]
pub static TEST_DRIVE: std::sync::OnceLock<(u8, &'static str)> = std::sync::OnceLock::new();

/// The share the drive `letter` is mapped to. It is read from this machine's own tables, never from the server, so one that is
/// off holds nothing up; a drive Windows remembers but could not connect is still known by its share.
#[cfg(windows)]
fn mapped_share(letter: u8) -> Option<String> {
    use windows_sys::Win32::Foundation::{ERROR_CONNECTION_UNAVAIL, NO_ERROR};
    use windows_sys::Win32::NetworkManagement::WNet::WNetGetConnectionW;
    use windows_sys::Win32::Storage::FileSystem::QueryDosDeviceW;
    #[cfg(any(test, feature = "test-support"))]
    if let Some((_, share)) = TEST_DRIVE.get().filter(|(drive, _)| *drive == letter) {
        return Some((*share).to_owned());
    }
    let name = [u16::from(letter), u16::from(b':'), 0];
    let mut text = [0u16; 2048];
    let read = |text: &[u16]| String::from_utf16_lossy(text.split(|unit| *unit == 0).next().unwrap_or_default());
    // SAFETY: `name` is NUL-terminated and `text` is writable for the length given.
    if unsafe { QueryDosDeviceW(name.as_ptr(), text.as_mut_ptr(), text.len() as u32) } != 0 {
        return share_of_device(&read(&text));
    }
    text[0] = 0;
    let mut length = text.len() as u32;
    // SAFETY: as above.
    let answer = unsafe { WNetGetConnectionW(name.as_ptr(), text.as_mut_ptr(), &mut length) };
    Some(read(&text)).filter(|share| matches!(answer, NO_ERROR | ERROR_CONNECTION_UNAVAIL) && share.starts_with(r"\\"))
}

/// The drive letter an absolute `path` starts with.
#[cfg(windows)]
fn drive_of(path: &Path) -> Option<u8> {
    match path.components().next()? {
        Component::Prefix(prefix) if path.has_root() => match prefix.kind() {
            std::path::Prefix::Disk(letter) => Some(letter.to_ascii_uppercase()),
            _ => None,
        },
        _ => None,
    }
}

/// `path` with a mapped drive spelled as its share: the form in which the drive's spelling of a folder and the share's are one.
/// Any other path is itself. Nothing on the network is asked.
pub fn share_form(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(share) = drive_of(path).and_then(mapped_share) {
        return Path::new(&share).join(path.components().skip(2).collect::<PathBuf>());
    }
    path.to_path_buf()
}

/// Whether `path` lies on a share, by its own spelling or by the drive mapped to it.
pub fn on_share(path: &Path) -> bool {
    matches!(share_form(path).components().next(), Some(Component::Prefix(prefix)) if matches!(prefix.kind(), std::path::Prefix::UNC(..)))
}

/// [`canonical`], but a folder reached through a mapped drive keeps the drive, where the OS answers the share: cmd.exe takes no
/// share as its working folder.
pub fn canonical_as_named(path: &Path) -> io::Result<PathBuf> {
    let real = canonical(path)?;
    #[cfg(windows)]
    if on_share(&real) {
        // The drive it is named by; for a link's path, the one the link leads to.
        let spelled = on_drive_of(path, &real);
        if spelled != real {
            return Ok(spelled);
        }
        let Ok(named) = node_realpath(path) else { return Ok(real) };
        let spelled = on_drive_of(&named, &real);
        // A DFS share's real path can lie on another server: the drive's own path is kept where it leads there. A link that leads
        // out of the folder the drive is mapped to has no path on the drive.
        if spelled == real && drive_of(&named).is_some() && canonical(&named).is_ok_and(|led| comparable(&led) == comparable(&real)) {
            return Ok(named);
        }
        return Ok(spelled);
    }
    Ok(real)
}

/// `real` spelled on the mapped drive `named` lies on, where it is on that drive's share; else `real` itself.
pub fn on_drive_of(named: &Path, real: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(letter) = drive_of(named)
        && let Some(spelled) = mapped_share(letter).and_then(|share| on_drive(letter, Path::new(&share), real))
    {
        return spelled;
    }
    #[cfg(not(windows))]
    let _ = named;
    real.to_path_buf()
}

/// `real`, which lies on `share`, spelled on the drive `letter` mapped to it.
#[cfg(windows)]
fn on_drive(letter: u8, share: &Path, real: &Path) -> Option<PathBuf> {
    let below = || real.components().skip(share.components().count()).collect::<PathBuf>();
    is_within(share, real).then(|| PathBuf::from(format!(r"{}:\", char::from(letter))).join(below()))
}

/// The canonical form of `path` through its nearest existing ancestor.
pub fn canonical_through_existing(path: &Path) -> io::Result<PathBuf> {
    let mut existing = path.to_path_buf();
    let mut missing: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        let Some(parent) = existing.parent().map(Path::to_path_buf) else { break };
        let Some(name) = existing.file_name().map(|n| n.to_os_string()) else { break };
        missing.push(name);
        existing = parent;
    }
    let mut real = canonical(&existing)?;
    for name in missing.into_iter().rev() {
        real.push(name);
    }
    Ok(real)
}

/// Node's `path.resolve`: absolute against the process folder, separators and `.`/`..` settled
/// lexically (a `..` at the root stays at the root), without touching the disk.
pub fn resolve(path: &Path) -> PathBuf {
    let path = if path.as_os_str().is_empty() { Path::new(".") } else { path };
    let full = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut out = PathBuf::new();
    for component in full.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Node's `canonicalPath` (`src/runtime/shared/worktrees/paths.mjs`): `resolve`, then the real path of
/// the nearest existing ancestor with the missing tail kept; the resolved path itself when no ancestor
/// can be read.
pub fn canonical_path(path: &Path) -> PathBuf {
    let full = resolve(path);
    let mut head = full.as_path();
    while !head.exists() {
        match head.parent() {
            Some(parent) => head = parent,
            None => return full,
        }
    }
    let Ok(real) = canonical(head) else { return full };
    match full.strip_prefix(head) {
        Ok(rest) if !rest.as_os_str().is_empty() => real.join(rest),
        _ => real,
    }
}

/// Absolute path of a project-relative entry; neither `..` nor a link may
/// leave the project.
pub fn project_entry_path(root: &Path, rel: &str) -> WsResult<PathBuf> {
    if !root.is_absolute() {
        return Err(WsError::invalid("Project root must be absolute."));
    }
    let root = lexical(root);
    let rel = rel.replace('\\', "/");
    let target = lexical(&root.join(rel));
    if !is_within(&root, &target) {
        return Err(WsError::denied(OUTSIDE_PROJECT));
    }
    let canonical_root = node_realpath(&root).map_err(|error| error.node())?;
    let canonical_target = node_realpath_through_existing(&target).map_err(|error| error.node())?;
    if !is_within(&canonical_root, &canonical_target) {
        return Err(WsError::denied(RESOLVES_OUTSIDE_PROJECT));
    }
    Ok(target)
}

/// Node's `fs.realpathSync` (the JS walk, not `.native`) failing: the call that failed (`lstat`, or `stat` and `readlink` of a link), its cause, and
/// the path it was made on, as the walk had built it.
#[derive(Debug)]
pub struct RealpathError {
    pub cause: io::Error,
    pub syscall: &'static str,
    pub at: PathBuf,
}

impl RealpathError {
    /// The error Node threw: its libuv name and `<name>: <description>, <syscall> '<path>'` text.
    pub fn node(&self) -> WsError {
        crate::nodeerr::io_error(&self.cause, self.syscall, &self.at)
    }
}

/// Node's `fs.realpathSync` (the JS walk, not `.native`): the path's components are taken one by one and a link is replaced by its target;
/// nothing else is rewritten, so a mapped drive letter stays a drive letter and an 8.3 name stays as given (the OS's canonical form names
/// the share, and spells the long name).
pub fn node_realpath(path: &Path) -> Result<PathBuf, RealpathError> {
    const MAX_LINKS: usize = 40;
    let fail = |cause: io::Error, syscall: &'static str, at: &Path| RealpathError { cause, syscall, at: at.to_path_buf() };
    let split = |full: &Path| {
        let mut root = PathBuf::new();
        let mut names = std::collections::VecDeque::new();
        for component in full.components() {
            match component {
                Component::Prefix(_) | Component::RootDir => root.push(component.as_os_str()),
                other => names.push_back(other.as_os_str().to_os_string()),
            }
        }
        (root, names)
    };
    let (mut resolved, mut names) = split(&resolve(path));
    if cfg!(windows) {
        std::fs::symlink_metadata(&resolved).map_err(|cause| fail(cause, "lstat", &resolved))?;
    }
    let mut links = 0;
    while let Some(name) = names.pop_front() {
        let next = resolved.join(&name);
        let meta = std::fs::symlink_metadata(&next).map_err(|cause| fail(cause, "lstat", &next))?;
        if !meta.file_type().is_symlink() {
            resolved = next;
            continue;
        }
        links += 1;
        if links > MAX_LINKS {
            return Err(fail(io::Error::other("too many symbolic links"), "lstat", &next));
        }
        // Node `stat`s the link (following it) before it reads it, so a dangling link fails as that `stat`.
        std::fs::metadata(&next).map_err(|cause| fail(cause, "stat", &next))?;
        let target = strip_verbatim(std::fs::read_link(&next).map_err(|cause| fail(cause, "readlink", &next))?);
        let (root, mut head) = split(&resolve(&resolved.join(target)));
        head.extend(names);
        (resolved, names) = (root, head);
    }
    Ok(resolved)
}

/// The real path of `path` through its nearest existing ancestor, as the guard reads it: `existsSync` of each ancestor, then
/// `resolve(realpathSync(existing), ...missing)`.
fn node_realpath_through_existing(path: &Path) -> Result<PathBuf, RealpathError> {
    let mut existing = path;
    let mut missing: Vec<&std::ffi::OsStr> = Vec::new();
    while !existing.exists() {
        let (Some(parent), Some(name)) = (existing.parent(), existing.file_name()) else { break };
        missing.push(name);
        existing = parent;
    }
    let mut real = node_realpath(existing)?;
    real.extend(missing.into_iter().rev());
    Ok(real)
}

pub const OUTSIDE_PROJECT: &str = "Path is outside the project.";
pub const RESOLVES_OUTSIDE_PROJECT: &str = "Path resolves outside the project.";

#[cfg(test)]
mod tests {
    use super::*;

    /// Node's `realpathSync` walk: a link's relative target is taken from the link's own folder, a component that is missing past it
    /// fails as `lstat` of the path the walk had built (the link replaced by its target), not of the spelling given, and a dangling link
    /// fails as the `stat` of the link itself.
    #[test]
    fn node_realpath_replaces_a_link_by_its_target_and_names_the_missing_component() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path()).unwrap();
        std::fs::create_dir_all(root.join("a").join("real")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("real", root.join("a").join("link")).unwrap();
        #[cfg(windows)]
        if std::os::windows::fs::symlink_dir("real", root.join("a").join("link")).is_err() {
            return;
        }
        assert_eq!(node_realpath(&root.join("a").join("link")).unwrap(), root.join("a").join("real"));
        let err = node_realpath(&root.join("a").join("link").join("gone")).unwrap_err();
        assert_eq!((err.syscall, err.at), ("lstat", root.join("a").join("real").join("gone")));
        #[cfg(unix)]
        std::os::unix::fs::symlink("nowhere", root.join("a").join("dangling")).unwrap();
        #[cfg(windows)]
        std::os::windows::fs::symlink_dir("nowhere", root.join("a").join("dangling")).unwrap();
        let err = node_realpath(&root.join("a").join("dangling")).unwrap_err();
        assert_eq!((err.syscall, err.at), ("stat", root.join("a").join("dangling")));
    }

    /// A drive letter's device names a share only for a mapped drive and for a share `subst` put on it.
    #[test]
    fn the_share_of_a_drive_is_read_from_its_device() {
        for (device, share) in [
            (r"\Device\LanmanRedirector\;P:000000000004a5f2\NAS\share", Some(r"\\NAS\share")),
            (r"\Device\WebDavRedirector\;W:0\host@SSL\DavWWWRoot\docs", Some(r"\\host@SSL\DavWWWRoot\docs")),
            (r"\??\UNC\NAS\share\team", Some(r"\\NAS\share\team")),
            (r"\Device\Mup\;LanmanRedirector\;P:0\NAS\share", Some(r"\\NAS\share")),
            (r"\Device\HarddiskVolume3", None),
            (r"\??\C:\work", None),
            (r"\??\C:\work\;P:0\NAS\share", None),
        ] {
            assert_eq!(share_of_device(device).as_deref(), share, "{device}");
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_mapped_drive_and_its_share_spell_one_folder() {
        TEST_DRIVE.set((b'P', r"\\NAS\share")).unwrap();
        assert_eq!(share_form(Path::new(r"p:\my-project\src")), Path::new(r"\\NAS\share\my-project\src"));
        assert_eq!(share_form(Path::new(r"P:\")), Path::new(r"\\NAS\share"));
        for own in [r"\\NAS\share\my-project", r"C:\my-project", r"P:relative", r"relative"] {
            assert_eq!(share_form(Path::new(own)).as_os_str(), own);
        }
        let share = Path::new(r"\\NAS\share");
        assert_eq!(on_drive(b'P', share, Path::new(r"\\nas\Share\My-Project")).unwrap().as_os_str(), r"P:\My-Project");
        assert_eq!(on_drive(b'P', share, share).unwrap().as_os_str(), r"P:\");
        assert_eq!(on_drive(b'P', share, Path::new(r"\\NAS\shared\x")), None);
        assert_eq!(on_drive_of(Path::new(r"P:\a"), Path::new(r"\\NAS\share\b")).as_os_str(), r"P:\b");
        for (named, real) in [(r"P:\a", r"\\NAS\other\b"), (r"\\NAS\share\a", r"\\NAS\share\b"), (r"P:\a", r"C:\b")] {
            assert_eq!(on_drive_of(Path::new(named), Path::new(real)).as_os_str(), real);
        }
        // A local folder is spelled as the OS spells it, whatever it is named by.
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(canonical_as_named(dir.path()).unwrap().as_os_str(), canonical(dir.path()).unwrap().as_os_str());
    }

    #[test]
    fn outside_and_symlink_escape_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path()).unwrap();
        std::fs::create_dir(root.join("in")).unwrap();
        assert_eq!(project_entry_path(&root, "in/new.txt").unwrap(), root.join("in").join("new.txt"));
        let err = project_entry_path(&root, "../escape.txt").unwrap_err();
        assert_eq!((err.reason.clone(), err.message.as_str()), (crate::error::Reason::PermissionDenied, "Path is outside the project."));
        let outside = tempfile::tempdir().unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(outside.path(), root.join("link")).unwrap();
        #[cfg(windows)]
        if std::os::windows::fs::symlink_dir(outside.path(), root.join("link")).is_err() {
            return;
        }
        let err = project_entry_path(&root, "link/x.txt").unwrap_err();
        assert_eq!(err.message, "Path resolves outside the project.");
    }
    /// A root that is gone fails as Node's `realpathSync` did: `lstat` of its first missing component.
    #[test]
    fn missing_root_fails_with_node_realpath_sync_text() {
        let dir = tempfile::tempdir().unwrap();
        let root = canonical(dir.path()).unwrap();
        let err = project_entry_path(&root.join("gone").join("deeper"), "a.ts").unwrap_err();
        assert_eq!(err.reason, crate::error::Reason::Coded("ENOENT"));
        assert_eq!(err.message, format!("ENOENT: no such file or directory, lstat '{}'", root.join("gone").display()));
    }

    /// `absoluteLocalPath` under the Windows rules, with the working directory's drive standing in for `{drive}` in a rooted path
    /// (`path.resolve` puts it on that drive). Non-string inputs are answered by the service's param check (tests/it/service.rs), not by
    /// this helper.
    #[cfg(windows)]
    #[test]
    fn absolute_local_path_follows_the_windows_rules() {
        let drive: String = std::env::current_dir().unwrap().to_string_lossy().chars().next().unwrap().to_ascii_uppercase().to_string();
        let cases: [(&str, Result<&str, &str>); 34] = [
            ("relative/dir", Err("path must be absolute.")),
            (".", Err("path must be absolute.")),
            ("..", Err("path must be absolute.")),
            ("./x", Err("path must be absolute.")),
            ("..\\x", Err("path must be absolute.")),
            ("C:foo", Err("path must be absolute.")),
            ("D:foo", Err("path must be absolute.")),
            ("C:", Err("path must be absolute.")),
            ("/dir", Ok("{drive}\\dir")),
            ("\\dir", Ok("{drive}\\dir")),
            ("/dir/../x/", Ok("{drive}\\x")),
            ("/", Ok("{drive}\\")),
            ("\\", Ok("{drive}\\")),
            ("//server", Ok("{drive}\\server")),
            ("\\\\server", Ok("{drive}\\server")),
            ("C:\\a\\b\\..\\c", Ok("C:\\a\\c")),
            ("c:/A/B/", Ok("c:\\A\\B")),
            ("C:\\a\\", Ok("C:\\a")),
            ("C:\\", Ok("C:\\")),
            ("C:\\..", Ok("C:\\")),
            ("//server/share", Ok("\\\\server\\share\\")),
            ("\\\\server\\share\\a\\..\\b\\", Ok("\\\\server\\share\\b")),
            ("//tmp/Mixed/", Ok("\\\\tmp\\Mixed\\")),
            ("\\\\?\\C:\\x\\y", Ok("\\\\?\\C:\\x\\y")),
            ("\\\\.\\C:\\x", Ok("\\\\.\\C:\\x")),
            ("\\\\?\\UNC\\srv\\sh\\a", Ok("\\\\?\\UNC\\srv\\sh\\a")),
            ("//?/C:/x", Ok("\\\\?\\C:\\x")),
            (" D:\\x ", Ok("D:\\x")),
            ("\tD:\\x\n", Ok("D:\\x")),
            ("\u{a0}\u{feff}D:\\x\u{a0}\u{feff}", Ok("D:\\x")),
            ("", Err("path is invalid.")),
            ("   ", Err("path is invalid.")),
            ("a\u{0}b", Err("path is invalid.")),
            ("C:\\a\u{0}", Err("path is invalid.")),
        ];
        for (text, want) in cases {
            let got = absolute_local_path(text).map(|path| path.to_string_lossy().into_owned()).map_err(|error| error.message);
            let want = want.map(|path| path.replace("{drive}", &format!("{drive}:"))).map_err(str::to_owned);
            assert_eq!(got, want, "{text:?}");
        }
        // The limit is 16384 UTF-16 units.
        let longest = format!("C:\\{}", "a".repeat(16_381));
        assert_eq!(absolute_local_path(&longest).unwrap().to_string_lossy(), longest);
        assert_eq!(absolute_local_path(&format!("{longest}a")).unwrap_err().message, "path is invalid.");
    }
    /// The same function under the POSIX rules: the criterion holds on both kinds of host.
    #[test]
    fn absolute_local_path_follows_the_posix_rules() {
        let cases: [(&str, Result<&str, &str>); 21] = [
            ("/a/b", Ok("/a/b")),
            ("/dir/../x/", Ok("/x")),
            ("/../..", Ok("/")),
            ("/", Ok("/")),
            ("//a//b", Ok("/a/b")),
            ("//server", Ok("/server")),
            ("relative/dir", Err("path must be absolute.")),
            (".", Err("path must be absolute.")),
            ("..", Err("path must be absolute.")),
            ("\\a\\b", Err("path must be absolute.")),
            ("C:\\x", Err("path must be absolute.")),
            ("C:/x", Err("path must be absolute.")),
            (" /a/b ", Ok("/a/b")),
            ("\t/a/b\n", Ok("/a/b")),
            ("\u{a0}\u{feff}/a/b\u{a0}\u{feff}", Ok("/a/b")),
            ("/a b/c", Ok("/a b/c")),
            ("/Mixed/CASE/", Ok("/Mixed/CASE")),
            ("/a/./b/./", Ok("/a/b")),
            ("", Err("path is invalid.")),
            ("   ", Err("path is invalid.")),
            ("/a\u{0}b", Err("path is invalid.")),
        ];
        for (text, want) in cases {
            let got =
                absolute_local_path_in(mixdog_js::nodepath::Style::Posix, text).map(|path| path.to_string_lossy().into_owned()).map_err(|error| error.message);
            assert_eq!(got, want.map(str::to_owned).map_err(str::to_owned), "{text:?}");
        }
        // The limit is 16384 UTF-16 units.
        let longest = format!("/{}", "a".repeat(16_383));
        assert_eq!(absolute_local_path_in(mixdog_js::nodepath::Style::Posix, &longest).unwrap().to_string_lossy(), longest);
        assert_eq!(absolute_local_path_in(mixdog_js::nodepath::Style::Posix, &format!("{longest}a")).unwrap_err().message, "path is invalid.");
    }
    /// A project path under the POSIX rules with `/home/user/work` as the working directory: the rule every project-path read of the
    /// workspace takes.
    #[test]
    fn project_path_follows_the_posix_rules() {
        let cases: [(&str, &str); 20] = [
            ("/home/user/proj", "/home/user/proj"),
            ("/home/user/proj/", "/home/user/proj"),
            ("//home//user/proj", "/home/user/proj"),
            ("/home/user/proj/sub/..", "/home/user/proj"),
            ("/../../proj", "/proj"),
            ("  /home/user/proj  ", "/home/user/proj"),
            ("\t/home/user/proj\n", "/home/user/proj"),
            ("/Home/User/PROJ", "/Home/User/PROJ"),
            ("proj", "/home/user/work/proj"),
            ("./proj", "/home/user/work/proj"),
            ("../work/proj", "/home/user/work/proj"),
            ("made/deep", "/home/user/work/made/deep"),
            ("../../../../x", "/x"),
            ("a\\b", "/home/user/work/a\\b"),
            ("C:\\proj", "/home/user/work/C:\\proj"),
            ("C:/proj", "/home/user/work/C:/proj"),
            ("/", "/"),
            ("", ""),
            ("   ", ""),
            ("/home/user/pr\u{0}oj", "/home/user/pr\u{0}oj"),
        ];
        for (text, want) in cases {
            assert_eq!(project_path_in(mixdog_js::nodepath::Style::Posix, "/home/user/work", text).unwrap_or_default(), want, "{text:?}");
        }
    }
}

/// The refusal of [`project_entry_path`] for a path beyond the project. Every caller gets the permission refusal; the phone's calls (which
/// ask for `nodeErrors`) are answered with Node's plain `Error` of the same text (service.rs `map_error`).
pub fn is_beyond_project(error: &WsError) -> bool {
    matches!(error.reason, crate::error::Reason::PermissionDenied) && (error.message == OUTSIDE_PROJECT || error.message == RESOLVES_OUTSIDE_PROJECT)
}
/// Node's `absoluteLocalPath` (local-files.ts): the string trimmed, shape-checked, required to be absolute by the host's
/// `path.isAbsolute` (on Windows that includes a rooted `\dir`, which `path.resolve` then puts on the working directory's drive), and
/// resolved by the host's `path.resolve`.
pub fn absolute_local_path(value: &str) -> WsResult<PathBuf> {
    absolute_local_path_in(mixdog_js::nodepath::Style::host(), value)
}
/// [`absolute_local_path`] under the path rules of `style` (Node's `path` is `path.win32` on a Windows host and `path.posix` elsewhere).
pub fn absolute_local_path_in(style: mixdog_js::nodepath::Style, value: &str) -> WsResult<PathBuf> {
    let text = mixdog_js::js_trim(value);
    if text.is_empty() || mixdog_js::utf16_len(text) > 16_384 || text.contains('\0') {
        return Err(WsError::invalid("path is invalid."));
    }
    if !mixdog_js::nodepath::is_absolute(style, text) {
        return Err(WsError::invalid("path must be absolute."));
    }
    Ok(PathBuf::from(mixdog_js::nodepath::resolve(style, &[text])))
}
/// How Node's project registry reads a path (`resolveProjectPath`, projects.mjs:251, behind `knownPath`, `ensureDir` and the catalog): the
/// string trimmed and, unless empty, resolved by the host's `path.resolve` against the working directory. Nothing else is checked and a
/// relative path is not refused, unlike `absoluteLocalPath` (local-files.ts:7), which the local-file operations use.
pub fn project_path(value: &str) -> Option<PathBuf> {
    let cwd = std::env::current_dir().map(|dir| dir.to_string_lossy().into_owned()).unwrap_or_default();
    project_path_in(mixdog_js::nodepath::Style::host(), &cwd, value).map(PathBuf::from)
}
/// [`project_path`] under the path rules of `style` with `cwd` as the working directory: Node's `toAbsolute` (projects.mjs:21),
/// `isAbsolute(text) ? resolve(text) : resolve(process.cwd(), text)`.
pub fn project_path_in(style: mixdog_js::nodepath::Style, cwd: &str, value: &str) -> Option<String> {
    use mixdog_js::nodepath::{is_absolute, resolve};
    let text = mixdog_js::js_trim(value);
    if text.is_empty() {
        return None;
    }
    Some(if is_absolute(style, text) { resolve(style, &[text]) } else { resolve(style, &[cwd, text]) })
}
