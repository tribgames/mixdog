//! libuv's wording of an OS failure, as Node's `err.message` carries it: `CODE: description,
//! syscall 'path'`.

use std::io;
use std::path::Path;

use mixdog_core_api::domain::fs::FsError;
use mixdog_core_api::domain::fs::FsErrorKind;
use mixdog_core_api::domain::fs::FsStep;

const UNKNOWN: (&str, &str) = ("UNKNOWN", "unknown error");

#[cfg(windows)]
fn by_code(code: i32) -> (&'static str, &'static str) {
    match code {
        2 | 3 | 15 | 53 | 123 | 161 => ("ENOENT", "no such file or directory"),
        4 => ("EMFILE", "too many open files"),
        5 | 1314 => ("EPERM", "operation not permitted"),
        19 => ("EROFS", "read-only file system"),
        32 | 33 => ("EBUSY", "resource busy or locked"),
        39 | 112 => ("ENOSPC", "no space left on device"),
        50 => ("ENOTSUP", "operation not supported on socket"),
        80 | 183 => ("EEXIST", "file already exists"),
        87 => ("EINVAL", "invalid argument"),
        145 => ("ENOTEMPTY", "directory not empty"),
        267 => ("ENOTDIR", "not a directory"),
        1 => ("EISDIR", "illegal operation on a directory"),
        _ => UNKNOWN,
    }
}

#[cfg(unix)]
fn by_code(code: i32) -> (&'static str, &'static str) {
    match code {
        libc::EPERM => ("EPERM", "operation not permitted"),
        libc::ENOENT => ("ENOENT", "no such file or directory"),
        libc::EIO => ("EIO", "i/o error"),
        libc::EACCES => ("EACCES", "permission denied"),
        libc::EBUSY => ("EBUSY", "resource busy or locked"),
        libc::EEXIST => ("EEXIST", "file already exists"),
        libc::ENOTDIR => ("ENOTDIR", "not a directory"),
        libc::EISDIR => ("EISDIR", "illegal operation on a directory"),
        libc::EINVAL => ("EINVAL", "invalid argument"),
        libc::EMFILE => ("EMFILE", "too many open files"),
        libc::ENOSPC => ("ENOSPC", "no space left on device"),
        libc::EROFS => ("EROFS", "read-only file system"),
        libc::ENOTEMPTY => ("ENOTEMPTY", "directory not empty"),
        libc::ENOTSUP => ("ENOTSUP", "operation not supported on socket"),
        _ => UNKNOWN,
    }
}

fn message((code, description): (&str, &str), syscall: &str, path: Option<&Path>) -> String {
    match path {
        Some(path) => format!("{code}: {description}, {syscall} '{}'", path.display()),
        None => format!("{code}: {description}, {syscall}"),
    }
}

/// Node's `err.code` of a failed OS call (`EBUSY`, `EPERM`, ...); `None` when the error is no OS error
/// or its code is not in this table (Node then reads `err.message`, which the caller keeps).
pub(super) fn io_code_name(error: &io::Error) -> Option<&'static str> {
    let (code, _) = by_code(error.raw_os_error()?);
    (code != UNKNOWN.0).then_some(code)
}

/// `err.message` of a failed `syscall` on `path`; an error that is not an OS error keeps its text.
pub(super) fn io_message(error: &io::Error, syscall: &str, path: Option<&Path>) -> String {
    match error.raw_os_error() {
        Some(code) => message(by_code(code), syscall, path),
        None => error.to_string(),
    }
}

/// `err.message` of a failed write, from the step of Node's `atomicWrite` the file service reports:
/// `open '<tmp>'`, `write`, `fsync` or `rename '<tmp>' -> '<target>'`. A failure that names no step
/// reads as the rename of a temp file named like Node's (`<name>.mixdog-tmp-<8 hex>` beside the target).
pub(super) fn write_message(error: &FsError, target: &Path) -> String {
    match error.step.as_deref() {
        Some(FsStep::Open { path }) => fs_message(error, "open", path.as_path()),
        Some(FsStep::Write) => message(kind_parts(&error.kind), "write", None),
        Some(FsStep::Fsync) => message(kind_parts(&error.kind), "fsync", None),
        Some(FsStep::Rename { from, to }) => rename_message(error, from.as_path(), to.as_path()),
        Some(FsStep::Unlink) => fs_message(error, "unlink", target),
        None => {
            let id = uuid::Uuid::new_v4().simple().to_string();
            let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            rename_message(error, &target.with_file_name(format!("{name}.mixdog-tmp-{}", &id[..8])), target)
        }
    }
}

/// `err.message` of a failed `readFileSync(target)`: the `open`, or for a directory (which opens)
/// the `read` that follows it, which names no path.
pub(super) fn read_message(error: &FsError, target: &Path) -> String {
    match error.kind {
        FsErrorKind::IsADirectory => message(kind_parts(&error.kind), "read", None),
        _ => fs_message(error, "open", target),
    }
}

/// `err.message` of a failed `rename` of `from` to `to`.
pub(super) fn rename_message(error: &FsError, from: &Path, to: &Path) -> String {
    let text = fs_message(error, "rename", from);
    // fs_message quotes one path; a rename names both.
    match text.strip_suffix('\'') {
        Some(head) => format!("{head}' -> '{}'", to.display()),
        None => text,
    }
}

/// The same for a file-service failure, which keeps only the kind of the OS error.
pub(super) fn fs_message(error: &FsError, syscall: &str, path: &Path) -> String {
    message(kind_parts(&error.kind), syscall, Some(path))
}

/// `CODE: description` of a file-service failure, where no call and path are named; `None` when
/// this table does not name the error (it covers fewer OS codes than libuv's).
pub(super) fn cause(kind: &FsErrorKind) -> Option<String> {
    let (code, description) = kind_parts(kind);
    (code != UNKNOWN.0).then(|| format!("{code}: {description}"))
}

fn kind_parts(kind: &FsErrorKind) -> (&'static str, &'static str) {
    match kind {
        FsErrorKind::NotFound => ("ENOENT", "no such file or directory"),
        FsErrorKind::PermissionDenied if cfg!(windows) => ("EPERM", "operation not permitted"),
        FsErrorKind::PermissionDenied => ("EACCES", "permission denied"),
        FsErrorKind::AlreadyExists => ("EEXIST", "file already exists"),
        FsErrorKind::NotADirectory => ("ENOTDIR", "not a directory"),
        FsErrorKind::IsADirectory => ("EISDIR", "illegal operation on a directory"),
        FsErrorKind::Io { os_code: Some(code) } => by_code(*code),
        _ => UNKNOWN,
    }
}
