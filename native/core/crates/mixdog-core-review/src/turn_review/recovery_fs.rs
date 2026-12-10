//! Native-path, symlink/reparse/nested-repo-safe filesystem primitives for state-comparison turn
//! recovery: no-replace placement for absent targets, guarded replace/remove with Windows
//! exclusive-handle locks and Unix `RENAME_EXCHANGE`, exact-case verification on Windows, and
//! verbatim `\\?\` long-path support.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "blocking file I/O inside ReviewDisk lane jobs")]

use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::path::PathBuf;

use mixdog_core_api::turn_review::RecoveryExcludedReason;
use mixdog_core_api::turn_review::UndoRootIdentity;
use mixdog_core_api::turn_review::file_mode_from_permissions;
use sha2::Digest;
use sha2::Sha256;

use super::undo_to_point::fs_ops;
use super::undo_to_point::manifest::OsFileId;

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

pub(super) fn sha256_lf_normalized_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
            hasher.update(b"\n");
            i += 2;
        } else {
            hasher.update(&bytes[i..i + 1]);
            i += 1;
        }
    }
    hasher.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Validates a root-relative forward-slashed path without trimming whitespace or normalizing case.
/// Rejects empty components, `.`, `..`, backslashes on Windows, and `.git` segments.
pub(super) fn validate_native_rel_path(rel_path: &str) -> Result<Vec<String>, RecoveryExcludedReason> {
    if rel_path.is_empty() || rel_path.starts_with('/') || rel_path.ends_with('/') {
        return Err(RecoveryExcludedReason::UnsafePath);
    }
    let mut parts = Vec::new();
    for comp in rel_path.split('/') {
        if comp.is_empty() || comp == "." || comp == ".." {
            return Err(RecoveryExcludedReason::UnsafePath);
        }
        if comp.contains('\0') {
            return Err(RecoveryExcludedReason::UnsafePath);
        }
        if cfg!(windows) && comp.contains('\\') {
            return Err(RecoveryExcludedReason::UnsafePath);
        }
        if comp == ".git" || (cfg!(windows) && is_windows_git_alias(comp)) {
            return Err(RecoveryExcludedReason::UnsafePath);
        }
        parts.push(comp.to_owned());
    }
    if parts.is_empty() {
        return Err(RecoveryExcludedReason::UnsafePath);
    }
    Ok(parts)
}

fn is_windows_git_alias(comp: &str) -> bool {
    let trimmed = comp.trim_end_matches(['.', ' ']);
    trimmed.eq_ignore_ascii_case(".git") || trimmed.eq_ignore_ascii_case("git~1")
}

/// Result of inspecting a single live path inside a verified workspace root.
#[derive(Clone, Debug)]
pub(super) enum LiveInspect {
    Absent,
    RegularFile { bytes: Vec<u8>, sha256: String, size: u64, mode: u32 },
    OverSizeLimit,
    Unreadable(String),
    NonRegular(String),
    Unsafe(String),
    CaseAliasConflict { expected: String, found: String },
    SharingViolation(String),
}

/// Payload-free streaming inspection of a live path (holds zero file bytes in memory).
#[derive(Clone, Debug)]
pub(super) enum LiveInspectMeta {
    Absent,
    RegularFile { sha256: String, lf_sha256: String, size: u64, mode: u32, file_id: Option<OsFileId> },
    OverSizeLimit { size: u64 },
    Unreadable(String),
    NonRegular(String),
    Unsafe(String),
    CaseAliasConflict { expected: String, found: String },
    SharingViolation(String),
}

/// Outcome of a guarded in-place mutation on one recovery path.
#[derive(Clone, Debug)]
pub(super) enum GuardedOpError {
    AlreadyExists,
    ChangedAfterTurn(String),
    SharingViolation(String),
    Unsafe(String),
    #[cfg_attr(not(windows), allow(dead_code, reason = "only a case-insensitive Windows folder has a case alias"))]
    CaseAliasConflict(String),
    Io(String),
    #[cfg(test)]
    SimulatedCrash(String),
}

/// Stable read result for background turn-start raw-byte capture.
#[derive(Clone, Debug)]
pub(super) enum StableReadResult {
    Captured { bytes: Vec<u8>, sha256: String, size: u64, mode: u32 },
    Unstable,
    Absent,
    Excluded,
}

/// Verify root identity and return any substitution error.
pub(super) fn verify_root(expected: &UndoRootIdentity) -> Result<(), String> {
    fs_ops::verify_root_identity(expected).map(|_| ())
}

/// Capture the OS identity of `root_path` (volume + file_id).
pub(super) fn capture_root(root_path: &str, kind: &str) -> Result<UndoRootIdentity, String> {
    fs_ops::capture_root_identity(root_path, kind).map_err(|e| format!("{e:?}"))
}

#[cfg(windows)]
fn to_long_path(path: &Path) -> PathBuf {
    let s = path.to_string_lossy().replace('/', r"\");
    if s.starts_with(r"\\?\") || s.starts_with(r"\\.\") {
        PathBuf::from(s)
    } else if let Some(rest) = s.strip_prefix(r"\\") {
        PathBuf::from(format!(r"\\?\UNC\{rest}"))
    } else if path.is_absolute() {
        PathBuf::from(format!(r"\\?\{s}"))
    } else {
        PathBuf::from(s)
    }
}

#[cfg(not(windows))]
fn to_long_path(path: &Path) -> PathBuf {
    path.to_path_buf()
}

fn is_sharing_violation(err: &io::Error) -> bool {
    #[cfg(windows)]
    {
        matches!(err.raw_os_error(), Some(32 | 33))
    }
    #[cfg(not(windows))]
    {
        let _ = err;
        false
    }
}

#[cfg(windows)]
fn is_reparse_point(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    (meta.file_attributes() & 0x0400) != 0
}

#[cfg(not(windows))]
fn is_reparse_point(_meta: &std::fs::Metadata) -> bool {
    false
}

/// Verify that `dir_path` (a child directory inside the workspace root, never the root itself)
/// does not contain a nested `.git` repository/submodule marker.
fn dir_has_nested_git(dir_path: &Path) -> bool {
    let marker = to_long_path(&dir_path.join(".git"));
    std::fs::symlink_metadata(&marker).is_ok()
}

/// Why removing `rel_path` under `root` now would remove the file that `other`, another spelling
/// of the same path, names; `None` when it would not: `other` resolves to nothing, or the directory
/// where the two spellings first differ lists both as separate entries. A lookup or listing that
/// fails is a reason too.
pub(super) fn live_case_alias(root: &Path, rel_path: &str, other: &str) -> Option<String> {
    let native = |comps: &[&str]| comps.iter().fold(root.to_path_buf(), |path, comp| path.join(comp));
    let (ours, theirs): (Vec<&str>, Vec<&str>) = (rel_path.split('/').collect(), other.split('/').collect());
    match std::fs::symlink_metadata(to_long_path(&native(&theirs))) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
        Err(e) => return Some(format!("cannot look up {other}, which existed at turn start, before removing {rel_path}: {e}")),
        Ok(_) => {}
    }
    let differ = ours.iter().zip(&theirs).position(|(a, b)| a != b)?;
    let listed: HashSet<std::ffi::OsString> = match std::fs::read_dir(to_long_path(&native(&theirs[..differ]))) {
        Ok(entries) => entries.flatten().map(|e| e.file_name()).collect(),
        Err(e) => return Some(format!("cannot list the folder of {other}, which existed at turn start, before removing {rel_path}: {e}")),
    };
    if listed.contains(std::ffi::OsStr::new(ours[differ])) && listed.contains(std::ffi::OsStr::new(theirs[differ])) {
        return None;
    }
    Some(format!("{other} existed at turn start and still names the same file as {rel_path}"))
}

/// Verify exact component casing inside `parent_dir` on Windows via directory enumeration so a
/// case-insensitive alias (`foo.txt` vs `Foo.txt`) is reported as a conflict rather than a match.
#[cfg(windows)]
fn exact_case_entry_name(parent_dir: &Path, expected_name: &str) -> Result<Option<String>, io::Error> {
    let long_parent = to_long_path(parent_dir);
    let entries = std::fs::read_dir(&long_parent)?;
    let expected_lower = expected_name.to_lowercase();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name == expected_name {
            return Ok(Some(name));
        }
        if name.to_lowercase() == expected_lower {
            return Ok(Some(name));
        }
    }
    Ok(None)
}

/// Walk from verified `root` through every parent component of `components` (excluding leaf),
/// refusing symlinks, junctions, reparse points, nested repositories (`.git`), and case aliases.
fn walk_parents_checked(
    root: &UndoRootIdentity,
    parents: &[String],
    create_missing: bool,
    created_out: &mut Vec<String>,
) -> Result<Option<PathBuf>, GuardedOpError> {
    verify_root(root).map_err(|d| GuardedOpError::Unsafe(format!("workspace root substituted: {d}")))?;
    let mut cur = PathBuf::from(&root.canonical_path);
    let mut rel_acc = String::new();
    for comp in parents {
        if !rel_acc.is_empty() {
            rel_acc.push('/');
        }
        rel_acc.push_str(comp);
        let next = cur.join(comp);
        let long_next = to_long_path(&next);
        match std::fs::symlink_metadata(&long_next) {
            Ok(meta) => {
                if meta.file_type().is_symlink() || is_reparse_point(&meta) {
                    return Err(GuardedOpError::Unsafe(format!("refusing to descend through symlink/reparse point at {rel_acc}")));
                }
                if !meta.is_dir() {
                    return Err(GuardedOpError::Unsafe(format!("parent component {rel_acc} is not a directory")));
                }
                #[cfg(windows)]
                if let Ok(Some(actual)) = exact_case_entry_name(&cur, comp)
                    && actual != *comp
                {
                    return Err(GuardedOpError::CaseAliasConflict(format!("Windows case-insensitive alias conflict on parent {rel_acc}: found {actual}")));
                }
                if dir_has_nested_git(&next) {
                    return Err(GuardedOpError::Unsafe(format!("refusing to descend into nested repository at {rel_acc}")));
                }
                cur = next;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                if !create_missing {
                    return Ok(None);
                }
                std::fs::create_dir(&long_next).map_err(|err| GuardedOpError::Io(format!("create dir {rel_acc}: {err}")))?;
                let _ = fs_ops::sync_dir(&to_long_path(&cur));
                created_out.push(rel_acc.clone());
                cur = next;
            }
            Err(e) if is_sharing_violation(&e) => {
                return Err(GuardedOpError::SharingViolation(format!("parent {rel_acc} is locked: {e}")));
            }
            Err(e) => {
                return Err(GuardedOpError::Io(format!("inspect parent {rel_acc}: {e}")));
            }
        }
    }
    Ok(Some(cur))
}

/// Inspect a live path inside a verified workspace root (no-follow, nested-repo check, exact-case
/// check on Windows, verbatim long path on Windows, bounded by `max_bytes`).
pub(super) fn inspect_live_path(root: &UndoRootIdentity, rel_path: &str, max_bytes: u64) -> LiveInspect {
    let comps = match validate_native_rel_path(rel_path) {
        Ok(c) => c,
        Err(_) => return LiveInspect::Unsafe(format!("invalid or unsafe relative path: {rel_path}")),
    };
    let (parents, leaf) = (&comps[..comps.len() - 1], &comps[comps.len() - 1]);
    let mut created = Vec::new();
    let parent_dir = match walk_parents_checked(root, parents, false, &mut created) {
        Ok(Some(p)) => p,
        Ok(None) => return LiveInspect::Absent,
        Err(GuardedOpError::Unsafe(d)) => return LiveInspect::Unsafe(d),
        Err(GuardedOpError::CaseAliasConflict(d)) => {
            return LiveInspect::CaseAliasConflict { expected: rel_path.to_owned(), found: d };
        }
        Err(GuardedOpError::SharingViolation(d)) => return LiveInspect::SharingViolation(d),
        Err(GuardedOpError::Io(d) | GuardedOpError::ChangedAfterTurn(d)) => return LiveInspect::Unreadable(d),
        Err(GuardedOpError::AlreadyExists) => return LiveInspect::Unsafe("unexpected conflict".into()),
        #[cfg(test)]
        Err(GuardedOpError::SimulatedCrash(d)) => return LiveInspect::Unreadable(d),
    };

    #[cfg(windows)]
    match exact_case_entry_name(&parent_dir, leaf) {
        Ok(None) => return LiveInspect::Absent,
        Ok(Some(actual)) if actual != *leaf => {
            return LiveInspect::CaseAliasConflict { expected: leaf.clone(), found: actual };
        }
        Ok(Some(_)) => {}
        Err(e) if is_sharing_violation(&e) => return LiveInspect::SharingViolation(e.to_string()),
        Err(e) => return LiveInspect::Unreadable(e.to_string()),
    }

    let target = parent_dir.join(leaf);
    let long_target = to_long_path(&target);
    let meta = match std::fs::symlink_metadata(&long_target) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return LiveInspect::Absent,
        Err(e) if is_sharing_violation(&e) => return LiveInspect::SharingViolation(e.to_string()),
        Err(e) => return LiveInspect::Unreadable(e.to_string()),
    };
    if meta.file_type().is_symlink() || is_reparse_point(&meta) {
        return LiveInspect::Unsafe(format!("target {rel_path} is a symlink or reparse point"));
    }
    if !meta.is_file() {
        return LiveInspect::NonRegular(format!("target {rel_path} is not a regular file"));
    }
    let size = meta.len();
    if size > max_bytes {
        return LiveInspect::OverSizeLimit;
    }
    match read_regular_nofollow_with_id(&long_target, max_bytes) {
        Ok((bytes, mode, _file_id)) => {
            let sha256 = sha256_hex(&bytes);
            LiveInspect::RegularFile { size: bytes.len() as u64, bytes, sha256, mode }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => LiveInspect::Absent,
        Err(e) if is_sharing_violation(&e) => LiveInspect::SharingViolation(e.to_string()),
        Err(e) if e.kind() == io::ErrorKind::FileTooLarge => LiveInspect::OverSizeLimit,
        Err(e) => LiveInspect::Unreadable(e.to_string()),
    }
}

/// Inspect a live path using a streaming SHA-256 reader (holds zero file payload bytes in memory).
pub(super) fn inspect_live_meta(root: &UndoRootIdentity, rel_path: &str, max_bytes: u64) -> LiveInspectMeta {
    let comps = match validate_native_rel_path(rel_path) {
        Ok(c) => c,
        Err(_) => return LiveInspectMeta::Unsafe(format!("invalid or unsafe relative path: {rel_path}")),
    };
    let (parents, leaf) = (&comps[..comps.len() - 1], &comps[comps.len() - 1]);
    let mut created = Vec::new();
    let parent_dir = match walk_parents_checked(root, parents, false, &mut created) {
        Ok(Some(p)) => p,
        Ok(None) => return LiveInspectMeta::Absent,
        Err(GuardedOpError::Unsafe(d)) => return LiveInspectMeta::Unsafe(d),
        Err(GuardedOpError::CaseAliasConflict(d)) => {
            return LiveInspectMeta::CaseAliasConflict { expected: rel_path.to_owned(), found: d };
        }
        Err(GuardedOpError::SharingViolation(d)) => return LiveInspectMeta::SharingViolation(d),
        Err(GuardedOpError::Io(d) | GuardedOpError::ChangedAfterTurn(d)) => return LiveInspectMeta::Unreadable(d),
        Err(GuardedOpError::AlreadyExists) => return LiveInspectMeta::Unsafe("unexpected conflict".into()),
        #[cfg(test)]
        Err(GuardedOpError::SimulatedCrash(d)) => return LiveInspectMeta::Unreadable(d),
    };

    #[cfg(windows)]
    match exact_case_entry_name(&parent_dir, leaf) {
        Ok(None) => return LiveInspectMeta::Absent,
        Ok(Some(actual)) if actual != *leaf => {
            return LiveInspectMeta::CaseAliasConflict { expected: leaf.clone(), found: actual };
        }
        Ok(Some(_)) => {}
        Err(e) if is_sharing_violation(&e) => return LiveInspectMeta::SharingViolation(e.to_string()),
        Err(e) => return LiveInspectMeta::Unreadable(e.to_string()),
    }

    let target = parent_dir.join(leaf);
    let long_target = to_long_path(&target);
    let meta = match std::fs::symlink_metadata(&long_target) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return LiveInspectMeta::Absent,
        Err(e) if is_sharing_violation(&e) => return LiveInspectMeta::SharingViolation(e.to_string()),
        Err(e) => return LiveInspectMeta::Unreadable(e.to_string()),
    };
    if meta.file_type().is_symlink() || is_reparse_point(&meta) {
        return LiveInspectMeta::Unsafe(format!("target {rel_path} is a symlink or reparse point"));
    }
    if !meta.is_file() {
        return LiveInspectMeta::NonRegular(format!("target {rel_path} is not a regular file"));
    }
    let size = meta.len();
    if size > max_bytes {
        return LiveInspectMeta::OverSizeLimit { size };
    }
    match hash_regular_nofollow_streaming(&long_target, max_bytes) {
        Ok((sha256, lf_sha256, actual_size, mode, file_id)) => LiveInspectMeta::RegularFile { sha256, lf_sha256, size: actual_size, mode, file_id },
        Err(e) if e.kind() == io::ErrorKind::NotFound => LiveInspectMeta::Absent,
        Err(e) if is_sharing_violation(&e) => LiveInspectMeta::SharingViolation(e.to_string()),
        Err(e) if e.kind() == io::ErrorKind::FileTooLarge => LiveInspectMeta::OverSizeLimit { size },
        Err(e) => LiveInspectMeta::Unreadable(e.to_string()),
    }
}

/// Read raw working-file bytes for background turn-start capture, verifying the file did not
/// change (inode/file_id, size, mtime) across the read.
pub(super) fn read_stable_start_file(root: &UndoRootIdentity, rel_path: &str, max_bytes: u64) -> StableReadResult {
    let comps = match validate_native_rel_path(rel_path) {
        Ok(c) => c,
        Err(_) => return StableReadResult::Excluded,
    };
    let (parents, leaf) = (&comps[..comps.len() - 1], &comps[comps.len() - 1]);
    let mut created = Vec::new();
    let parent_dir = match walk_parents_checked(root, parents, false, &mut created) {
        Ok(Some(p)) => p,
        Ok(None) => return StableReadResult::Absent,
        Err(GuardedOpError::AlreadyExists) => return StableReadResult::Unstable,
        Err(_) => return StableReadResult::Excluded,
    };

    #[cfg(windows)]
    match exact_case_entry_name(&parent_dir, leaf) {
        Ok(None) => return StableReadResult::Absent,
        Ok(Some(actual)) if actual != *leaf => return StableReadResult::Excluded,
        Ok(Some(_)) => {}
        Err(_) => return StableReadResult::Excluded,
    }

    let target = parent_dir.join(leaf);
    let long_target = to_long_path(&target);
    let meta1 = match std::fs::symlink_metadata(&long_target) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return StableReadResult::Absent,
        Err(_) => return StableReadResult::Excluded,
    };
    if meta1.file_type().is_symlink() || is_reparse_point(&meta1) || !meta1.is_file() || meta1.len() > max_bytes {
        return StableReadResult::Excluded;
    }

    let stamp1 = file_stamp_of(&meta1);
    let (bytes, mode, handle_stamp) = match read_regular_nofollow_with_stamp(&long_target, max_bytes) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return StableReadResult::Absent,
        Err(_) => return StableReadResult::Excluded,
    };

    let meta2 = match std::fs::symlink_metadata(&long_target) {
        Ok(m) => m,
        Err(_) => return StableReadResult::Unstable,
    };
    if meta2.file_type().is_symlink() || is_reparse_point(&meta2) || !meta2.is_file() {
        return StableReadResult::Unstable;
    }
    let stamp2 = file_stamp_of(&meta2);
    if stamp1 != stamp2 || stamp1 != handle_stamp || bytes.len() as u64 != stamp1.size {
        return StableReadResult::Unstable;
    }
    let sha256 = sha256_hex(&bytes);
    StableReadResult::Captured { size: bytes.len() as u64, bytes, sha256, mode }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct RawStamp {
    size: u64,
    mtime: Option<std::time::SystemTime>,
    #[cfg(unix)]
    dev_ino: (u64, u64),
    #[cfg(windows)]
    ctime: Option<std::time::SystemTime>,
}

fn file_stamp_of(meta: &std::fs::Metadata) -> RawStamp {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        RawStamp { size: meta.len(), mtime: meta.modified().ok(), dev_ino: (meta.dev(), meta.ino()) }
    }
    #[cfg(windows)]
    {
        RawStamp { size: meta.len(), mtime: meta.modified().ok(), ctime: meta.created().ok() }
    }
    #[cfg(not(any(unix, windows)))]
    {
        RawStamp { size: meta.len(), mtime: meta.modified().ok() }
    }
}

fn os_file_id_of_file(file: &std::fs::File) -> Option<OsFileId> {
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::HANDLE;
        use windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION;
        use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle;

        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as HANDLE, &mut info) };
        if ok == 0 {
            return None;
        }
        let index = (u128::from(info.nFileIndexHigh) << 64) | u128::from(info.nFileIndexLow);
        Some(OsFileId { volume: u64::from(info.dwVolumeSerialNumber), index })
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = file.metadata().ok()?;
        Some(OsFileId { volume: meta.dev(), index: u128::from(meta.ino()) })
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        None
    }
}

fn open_regular_nofollow_ro(path: &Path) -> io::Result<(std::fs::File, std::fs::Metadata)> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.custom_flags(0x0020_0000); // FILE_FLAG_OPEN_REPARSE_POINT
    }
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    if meta.file_type().is_symlink() || is_reparse_point(&meta) || !meta.is_file() {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "not a regular file"));
    }
    Ok((file, meta))
}

fn read_regular_nofollow_with_id(path: &Path, max_bytes: u64) -> io::Result<(Vec<u8>, u32, Option<OsFileId>)> {
    let (bytes, mode, _, fid) = read_regular_nofollow_with_stamp_and_id(path, max_bytes)?;
    Ok((bytes, mode, fid))
}

fn read_regular_nofollow_with_stamp(path: &Path, max_bytes: u64) -> io::Result<(Vec<u8>, u32, RawStamp)> {
    let (bytes, mode, stamp, _) = read_regular_nofollow_with_stamp_and_id(path, max_bytes)?;
    Ok((bytes, mode, stamp))
}

fn read_regular_nofollow_with_stamp_and_id(path: &Path, max_bytes: u64) -> io::Result<(Vec<u8>, u32, RawStamp, Option<OsFileId>)> {
    use std::io::Read;
    let (file, meta) = open_regular_nofollow_ro(path)?;
    if meta.len() > max_bytes {
        return Err(io::Error::from(io::ErrorKind::FileTooLarge));
    }
    let fid = os_file_id_of_file(&file);
    let stamp = file_stamp_of(&meta);
    let mode = file_mode_from_permissions(&meta.permissions()).unwrap_or(0o644);
    let mut bytes = Vec::with_capacity(meta.len().min(max_bytes) as usize);
    let mut limited = file.take(max_bytes.saturating_add(1));
    limited.read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(io::Error::from(io::ErrorKind::FileTooLarge));
    }
    Ok((bytes, mode, stamp, fid))
}

fn hash_regular_nofollow_streaming(path: &Path, max_bytes: u64) -> io::Result<(String, String, u64, u32, Option<OsFileId>)> {
    use std::io::Read;
    let (mut file, meta) = open_regular_nofollow_ro(path)?;
    if meta.len() > max_bytes {
        return Err(io::Error::from(io::ErrorKind::FileTooLarge));
    }
    let fid = os_file_id_of_file(&file);
    let mode = file_mode_from_permissions(&meta.permissions()).unwrap_or(0o644);
    let mut raw_hasher = Sha256::new();
    let mut lf_hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;
    let mut pending_cr = false;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > max_bytes {
            return Err(io::Error::from(io::ErrorKind::FileTooLarge));
        }
        let chunk = &buf[..n];
        raw_hasher.update(chunk);
        let mut i = 0;
        if pending_cr {
            if chunk[0] == b'\n' {
                lf_hasher.update(b"\n");
                i = 1;
            } else {
                lf_hasher.update(b"\r");
            }
            pending_cr = false;
        }
        while i < chunk.len() {
            if chunk[i] == b'\r' {
                if i + 1 < chunk.len() {
                    if chunk[i + 1] == b'\n' {
                        lf_hasher.update(b"\n");
                        i += 2;
                    } else {
                        lf_hasher.update(b"\r");
                        i += 1;
                    }
                } else {
                    pending_cr = true;
                    i += 1;
                }
            } else {
                let start = i;
                while i < chunk.len() && chunk[i] != b'\r' {
                    i += 1;
                }
                lf_hasher.update(&chunk[start..i]);
            }
        }
    }
    if pending_cr {
        lf_hasher.update(b"\r");
    }
    let raw_sha = raw_hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    let lf_sha = lf_hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok((raw_sha, lf_sha, total, mode, fid))
}

/// Create a staging file at `stage_name` inside `rel_path`'s parent directory, fsync it, and
/// return its OS file identity (`OsFileId`) so the caller can durably record `stage_file_id`
/// in the intent journal BEFORE any placement or swap syscall runs.
pub(super) fn stage_file_for_intent(
    root: &UndoRootIdentity,
    rel_path: &str,
    stage_name: &str,
    bytes: &[u8],
    mode: u32,
    create_parents: bool,
    created_dirs_out: &mut Vec<String>,
) -> Result<Option<OsFileId>, GuardedOpError> {
    let comps = validate_native_rel_path(rel_path).map_err(|_| GuardedOpError::Unsafe(format!("unsafe path {rel_path}")))?;
    let parents = &comps[..comps.len() - 1];
    let Some(parent_dir) = walk_parents_checked(root, parents, create_parents, created_dirs_out)? else {
        return Err(GuardedOpError::ChangedAfterTurn(format!("parent directory for {rel_path} is missing")));
    };
    #[cfg(windows)]
    if create_parents && let Ok(Some(_)) = exact_case_entry_name(&parent_dir, &comps[comps.len() - 1]) {
        return Err(GuardedOpError::AlreadyExists);
    }
    let long_stage = to_long_path(&parent_dir.join(stage_name));
    write_stage_file(&long_stage, bytes, mode)
}

pub(super) type BeforePlaceHook = dyn Fn(&str, &Path) + Send + Sync;
pub(super) type AfterDisplaceHook = dyn Fn(&str, &Path) -> Result<(), String> + Send + Sync;

/// Atomically place a pre-staged file (`stage_name`) at `rel_path` ONLY IF ABSENT (no-replace).
/// Invokes `before_place` right before the atomic placement syscall.
#[allow(clippy::too_many_arguments)]
pub(super) fn place_staged_absent_noreplace(
    root: &UndoRootIdentity,
    rel_path: &str,
    stage_name: &str,
    stage_file_id: Option<OsFileId>,
    bytes: &[u8],
    mode: u32,
    before_place: Option<&BeforePlaceHook>,
) -> Result<(), GuardedOpError> {
    let comps = validate_native_rel_path(rel_path).map_err(|_| GuardedOpError::Unsafe(format!("unsafe path {rel_path}")))?;
    let (parents, leaf) = (&comps[..comps.len() - 1], &comps[comps.len() - 1]);
    let mut dummy = Vec::new();
    let Some(parent_dir) = walk_parents_checked(root, parents, false, &mut dummy)? else {
        return Err(GuardedOpError::Io(format!("parent directory disappeared for {rel_path}")));
    };

    if let Some(hook) = before_place {
        hook(rel_path, Path::new(&root.canonical_path));
    }

    let expected_sha = sha256_hex(bytes);
    let expected_size = bytes.len() as u64;
    let res = rename_noreplace_in_dir(&parent_dir, stage_name, leaf, mode);
    match res {
        Ok(()) => {
            let _ = fs_ops::sync_dir(&to_long_path(&parent_dir));
            Ok(())
        }
        Err(e) => {
            let _ = remove_verified_temp_file(&parent_dir, stage_name, stage_file_id, &expected_sha, expected_size);
            if e.kind() == io::ErrorKind::AlreadyExists {
                Err(GuardedOpError::AlreadyExists)
            } else if is_sharing_violation(&e) {
                Err(GuardedOpError::SharingViolation(e.to_string()))
            } else {
                Err(GuardedOpError::Io(format!("no-replace placement on {rel_path}: {e}")))
            }
        }
    }
}

/// Guarded in-place replacement of an existing regular file at `rel_path` using a pre-staged file
/// (`stage_name`, `stage_file_id`) and pre-recorded `disp_name`. Live bytes MUST match
/// `(expected_sha256, expected_size)` (and exact case on Windows).
#[allow(clippy::too_many_arguments)]
pub(super) fn replace_staged_present_guarded(
    root: &UndoRootIdentity,
    rel_path: &str,
    stage_name: &str,
    stage_file_id: Option<OsFileId>,
    disp_name: &str,
    expected_sha256: &str,
    expected_size: u64,
    new_bytes: &[u8],
    new_mode: u32,
    before_place: Option<&BeforePlaceHook>,
    after_displace: Option<&AfterDisplaceHook>,
) -> Result<(), GuardedOpError> {
    let comps = validate_native_rel_path(rel_path).map_err(|_| GuardedOpError::Unsafe(format!("unsafe path {rel_path}")))?;
    let (parents, leaf) = (&comps[..comps.len() - 1], &comps[comps.len() - 1]);
    let mut created = Vec::new();
    let Some(parent_dir) = walk_parents_checked(root, parents, false, &mut created)? else {
        return Err(GuardedOpError::ChangedAfterTurn(format!("parent directory for {rel_path} is missing")));
    };

    #[cfg(windows)]
    {
        replace_present_windows(
            root,
            &parent_dir,
            rel_path,
            leaf,
            stage_name,
            stage_file_id,
            disp_name,
            expected_sha256,
            expected_size,
            new_bytes,
            new_mode,
            before_place,
            after_displace,
        )
    }
    #[cfg(unix)]
    {
        let _ = disp_name;
        replace_present_unix(
            root,
            &parent_dir,
            rel_path,
            leaf,
            stage_name,
            stage_file_id,
            expected_sha256,
            expected_size,
            new_bytes,
            new_mode,
            before_place,
            after_displace,
        )
    }
}

/// Guarded removal of an existing regular file at `rel_path` whose live bytes MUST match
/// `(expected_sha256, expected_size)` (and exact case on Windows), pruning only empty ancestor
/// directories listed in `removable_ancestors`.
pub(super) fn remove_staged_present_guarded(
    root: &UndoRootIdentity,
    rel_path: &str,
    disp_name: &str,
    expected_sha256: &str,
    expected_size: u64,
    removable_ancestors: &[String],
) -> Result<(), GuardedOpError> {
    let comps = validate_native_rel_path(rel_path).map_err(|_| GuardedOpError::Unsafe(format!("unsafe path {rel_path}")))?;
    let (parents, leaf) = (&comps[..comps.len() - 1], &comps[comps.len() - 1]);
    let mut created = Vec::new();
    let Some(parent_dir) = walk_parents_checked(root, parents, false, &mut created)? else {
        return Err(GuardedOpError::ChangedAfterTurn(format!("parent directory for {rel_path} is missing")));
    };

    #[cfg(windows)]
    {
        let _ = disp_name;
        remove_present_windows(&parent_dir, rel_path, leaf, expected_sha256, expected_size)?;
    }
    #[cfg(unix)]
    {
        remove_present_unix(&parent_dir, rel_path, leaf, disp_name, expected_sha256, expected_size)?;
    }
    let _ = fs_ops::sync_dir(&to_long_path(&parent_dir));
    prune_empty_dirs_checked(root, removable_ancestors);
    Ok(())
}

/// Crash-reconciliation action for one incomplete `RecoveryIntentPath` on disk:
/// - Never overwrites an unexplained live file or user file created during restart.
/// - Restores a displaced file back to `rel_path` via no-replace rename if the crash happened
///   between displacement and placement and `rel_path` is still absent.
/// - Unlinks leftover stage/disp files ONLY after proving they hold our exact staged/displaced bytes.
/// - Credits `CreateAbsent` / `ReplacePresent` as completed ONLY when `live` matches BOTH
///   `stage_file_id` AND `expected_after` (never crediting a user's recreated file with identical bytes).
#[allow(clippy::too_many_arguments)]
pub(super) fn reconcile_intent_path_on_disk(
    root: &UndoRootIdentity,
    rel_path: &str,
    expected_before: Option<(&str, u64, u32)>,
    expected_after: Option<(&str, u64)>,
    stage_name: Option<&str>,
    disp_name: Option<&str>,
    stage_file_id: Option<OsFileId>,
    has_reapply_backup: bool,
    max_file_bytes: u64,
) -> bool {
    let Ok(comps) = validate_native_rel_path(rel_path) else {
        return false;
    };
    let (parents, leaf) = (&comps[..comps.len() - 1], &comps[comps.len() - 1]);
    let mut created = Vec::new();
    let Ok(Some(parent_dir)) = walk_parents_checked(root, parents, false, &mut created) else {
        // Parent missing -> only RemovePresent could be already absent.
        return expected_before.is_some() && expected_after.is_none();
    };

    let live_before = inspect_live_meta(root, rel_path, max_file_bytes);
    let live_matches_staged_after = match (expected_after, stage_file_id, &live_before) {
        (Some((exp_sha, exp_sz)), Some(sfid), LiveInspectMeta::RegularFile { sha256, size, file_id: Some(lfid), .. }) => {
            *lfid == sfid && sha256 == exp_sha && *size == exp_sz
        }
        _ => false,
    };

    // 1. Handle leftover displacement sibling (Windows crash between displace and place, or after
    //    place before delete-on-close; Unix remove_present crash).
    let mut restored_displaced_to_leaf = false;
    if let Some(dname) = disp_name
        && let Some((bef_sha, bef_sz, bef_mode)) = expected_before
    {
        let disp_long = to_long_path(&parent_dir.join(dname));
        let disp_is_ours =
            hash_regular_nofollow_streaming(&disp_long, max_file_bytes.max(bef_sz)).ok().is_some_and(|(sha, _, sz, _, _)| sha == bef_sha && sz == bef_sz);
        if disp_is_ours {
            if matches!(live_before, LiveInspectMeta::Absent) && expected_after.is_some() {
                // Crash right between displacement and placement: restore displaced original back
                // to `leaf` via atomic no-replace rename (never overwrites a racing user file).
                if rename_noreplace_in_dir(&parent_dir, dname, leaf, bef_mode).is_ok() {
                    let _ = fs_ops::sync_dir(&to_long_path(&parent_dir));
                    restored_displaced_to_leaf = true;
                }
            } else if live_matches_staged_after || (expected_after.is_none() && matches!(live_before, LiveInspectMeta::Absent)) || has_reapply_backup {
                // Placement already succeeded (proven by `stage_file_id`), or remove completed, or
                // user wrote a new file at `leaf` during restart while `expected_before` is safely
                // backed up in private storage: remove verified displacement temp file only.
                let _ = remove_verified_temp_file(&parent_dir, dname, None, bef_sha, bef_sz);
            }
        }
    }

    // 2. Handle leftover staging sibling (clean up ONLY when proven to be our staged bytes or
    //    our verified displaced `expected_before` after a completed Unix exchange).
    if let Some(sname) = stage_name
        && let Some((aft_sha, aft_sz)) = expected_after
    {
        // Unswapped staging file: must match BOTH `stage_file_id` (if known) AND `expected_after`.
        let removed_unswapped = remove_verified_temp_file(&parent_dir, sname, stage_file_id, aft_sha, aft_sz).is_ok();
        if !removed_unswapped
            && (live_matches_staged_after || has_reapply_backup)
            && let Some((bef_sha, bef_sz, _)) = expected_before
        {
            // Unix crash right after RENAME_EXCHANGE succeeded: `stage_name` holds the verified
            // displaced `expected_before`, and `leaf` holds our `stage_file_id` or, with that
            // content backed up in private storage, whatever the user wrote during restart.
            let _ = remove_verified_temp_file(&parent_dir, sname, None, bef_sha, bef_sz);
        }
    }

    if restored_displaced_to_leaf {
        return false;
    }

    // 3. Decide whether this incomplete path is proven to have landed on disk.
    match (expected_before, expected_after) {
        (_, Some(_)) => live_matches_staged_after,
        (Some(_), None) => {
            // RemovePresent: completed iff `leaf` is absent and `disp_name` (if any) is also gone.
            let disp_still_present = disp_name.is_some_and(|d| std::fs::symlink_metadata(to_long_path(&parent_dir.join(d))).is_ok());
            matches!(live_before, LiveInspectMeta::Absent) && !disp_still_present
        }
        (None, None) => false,
    }
}

/// Prune empty ancestor directories listed in `dirs` (deepest first), never following symlinks or
/// crossing outside `root`.
pub(super) fn prune_empty_dirs_checked(root: &UndoRootIdentity, dirs: &[String]) {
    if dirs.is_empty() || verify_root(root).is_err() {
        return;
    }
    let mut sorted: Vec<String> = dirs.to_vec();
    sorted.sort_by(|a, b| b.matches('/').count().cmp(&a.matches('/').count()).then_with(|| b.len().cmp(&a.len())));
    let mut seen = HashSet::new();
    let root_path = Path::new(&root.canonical_path);
    for rel in sorted {
        if !seen.insert(rel.clone()) {
            continue;
        }
        let Ok(comps) = validate_native_rel_path(&rel) else {
            continue;
        };
        let mut cur = root_path.to_path_buf();
        let mut safe = true;
        for c in &comps {
            cur.push(c);
            let long_cur = to_long_path(&cur);
            match std::fs::symlink_metadata(&long_cur) {
                Ok(m) if !m.file_type().is_symlink() && !is_reparse_point(&m) && m.is_dir() => {}
                _ => {
                    safe = false;
                    break;
                }
            }
        }
        if safe {
            let _ = std::fs::remove_dir(to_long_path(&cur));
        }
    }
}

pub(super) fn unique_stage_name(leaf: &str) -> String {
    use std::sync::atomic::AtomicU64;
    use std::sync::atomic::Ordering;
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let id = SEQ.fetch_add(1, Ordering::Relaxed);
    let prefix: String = leaf.chars().take(16).filter(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '-').collect();
    format!(".mixdog-rec-{}-{}-{}.tmp", std::process::id(), id, if prefix.is_empty() { "f" } else { &prefix })
}

fn write_stage_file(long_stage: &Path, bytes: &[u8], mode: u32) -> Result<Option<OsFileId>, GuardedOpError> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(mode & 0o777);
    }
    let mut f = opts.open(long_stage).map_err(|e| GuardedOpError::Io(format!("create stage file: {e}")))?;
    f.write_all(bytes).map_err(|e| {
        let _ = std::fs::remove_file(long_stage);
        GuardedOpError::Io(format!("write stage file: {e}"))
    })?;
    f.sync_all().map_err(|e| {
        let _ = std::fs::remove_file(long_stage);
        GuardedOpError::Io(format!("fsync stage file: {e}"))
    })?;
    let fid = os_file_id_of_file(&f);
    #[cfg(not(unix))]
    let _ = mode;
    Ok(fid)
}

/// Remove a private staging or displacement temp file ONLY after proving it is a regular file
/// matching `expected_sha256`, `expected_size`, and (when provided) `expected_file_id`.
/// Never unlinks bytes that are not proven to be ours.
#[cfg(windows)]
fn remove_verified_temp_file(parent_dir: &Path, name: &str, expected_file_id: Option<OsFileId>, expected_sha256: &str, expected_size: u64) -> io::Result<()> {
    use std::io::Read;
    let long_path = to_long_path(&parent_dir.join(name));
    let mut file = match open_win_for_rename(&long_path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if meta.file_type().is_symlink() || is_reparse_point(&meta) || !meta.is_file() || meta.len() != expected_size {
        return Err(io::Error::other("temp file metadata mismatch; refusing to unlink"));
    }
    if let Some(exp_id) = expected_file_id
        && os_file_id_of_file(&file) != Some(exp_id)
    {
        return Err(io::Error::other("temp file identity mismatch; refusing to unlink"));
    }
    let mut buf = Vec::with_capacity(expected_size as usize);
    file.read_to_end(&mut buf)?;
    if buf.len() as u64 != expected_size || sha256_hex(&buf) != expected_sha256 {
        return Err(io::Error::other("temp file bytes mismatch; refusing to unlink"));
    }
    let _ = set_win_readonly_handle(&file, false);
    set_win_delete_on_close(&file)?;
    drop(file);
    let _ = fs_ops::sync_dir(&to_long_path(parent_dir));
    Ok(())
}

#[cfg(unix)]
fn remove_verified_temp_file(parent_dir: &Path, name: &str, expected_file_id: Option<OsFileId>, expected_sha256: &str, expected_size: u64) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::io::AsRawFd;

    let dir_fd = open_unix_dir_nofollow(parent_dir)?;
    let c_name = CString::new(name.as_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "nul in name"))?;
    let path = parent_dir.join(name);
    let (bytes, _, live_id) = match read_regular_nofollow_with_id(&path, expected_size) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if bytes.len() as u64 != expected_size || sha256_hex(&bytes) != expected_sha256 {
        return Err(io::Error::other("temp file bytes mismatch; refusing to unlink"));
    }
    let Some(verified_id) = live_id else {
        return Err(io::Error::other("temp file identity unavailable; refusing to unlink"));
    };
    if let Some(exp_id) = expected_file_id
        && verified_id != exp_id
    {
        return Err(io::Error::other("temp file identity mismatch; refusing to unlink"));
    }
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatat(dir_fd.as_raw_fd(), c_name.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ENOENT) {
            return Ok(());
        }
        return Err(err);
    }
    if st.st_dev as u64 != verified_id.volume || u128::from(st.st_ino) != verified_id.index {
        return Err(io::Error::other("temp file entry changed before unlink; refusing to unlink"));
    }
    if unsafe { libc::unlinkat(dir_fd.as_raw_fd(), c_name.as_ptr(), 0) } != 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::ENOENT) {
            return Err(err);
        }
    }
    let _ = fs_ops::sync_dir(parent_dir);
    Ok(())
}

#[cfg(windows)]
fn rename_noreplace_in_dir(parent_dir: &Path, from_name: &str, to_name: &str, mode: u32) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::FILE_RENAME_INFO;
    use windows_sys::Win32::Storage::FileSystem::FileRenameInfo;
    use windows_sys::Win32::Storage::FileSystem::SetFileInformationByHandle;

    let from_path = to_long_path(&parent_dir.join(from_name));
    let file = open_win_for_rename(&from_path)?;
    let dst_path = to_long_path(&parent_dir.join(to_name));
    let wide: Vec<u16> = dst_path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let header_size = std::mem::size_of::<FILE_RENAME_INFO>();
    let total_size = header_size + wide.len() * std::mem::size_of::<u16>();
    let mut buf = vec![0u8; total_size];
    unsafe {
        let info = buf.as_mut_ptr() as *mut FILE_RENAME_INFO;
        (*info).Anonymous.ReplaceIfExists = false;
        (*info).RootDirectory = std::ptr::null_mut();
        (*info).FileNameLength = ((wide.len() - 1) * std::mem::size_of::<u16>()) as u32;
        std::ptr::copy_nonoverlapping(wide.as_ptr(), (*info).FileName.as_mut_ptr(), wide.len());
        let ok = SetFileInformationByHandle(file.as_raw_handle() as HANDLE, FileRenameInfo, buf.as_ptr() as *const _, total_size as u32);
        if ok == 0 {
            let err = io::Error::last_os_error();
            if matches!(err.raw_os_error(), Some(80 | 183)) {
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, err));
            }
            return Err(err);
        }
    }
    if (mode & 0o222) == 0 {
        let _ = set_win_readonly_handle(&file, true);
    }
    Ok(())
}

#[cfg(windows)]
fn open_win_for_rename(long_path: &Path) -> io::Result<std::fs::File> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::CreateFileW;
    use windows_sys::Win32::Storage::FileSystem::DELETE;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
    use windows_sys::Win32::Storage::FileSystem::FILE_GENERIC_READ;
    use windows_sys::Win32::Storage::FileSystem::FILE_WRITE_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::OPEN_EXISTING;

    let wide: Vec<u16> = long_path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let handle = unsafe {
        CreateFileW(
            wide.as_ptr(),
            DELETE | FILE_GENERIC_READ | FILE_WRITE_ATTRIBUTES,
            0, // Exclusive lock: zero TOCTOU window!
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { std::fs::File::from_raw_handle(handle as *mut _) })
}

#[cfg(windows)]
fn set_win_readonly_handle(file: &std::fs::File, readonly: bool) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_READONLY;
    use windows_sys::Win32::Storage::FileSystem::FILE_BASIC_INFO;
    use windows_sys::Win32::Storage::FileSystem::FileBasicInfo;
    use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandleEx;
    use windows_sys::Win32::Storage::FileSystem::SetFileInformationByHandle;

    let mut info: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
    let ok = unsafe {
        GetFileInformationByHandleEx(
            file.as_raw_handle() as HANDLE,
            FileBasicInfo,
            &mut info as *mut _ as *mut _,
            std::mem::size_of::<FILE_BASIC_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if readonly {
        info.FileAttributes |= FILE_ATTRIBUTE_READONLY;
    } else {
        info.FileAttributes &= !FILE_ATTRIBUTE_READONLY;
        if info.FileAttributes == 0 {
            info.FileAttributes = FILE_ATTRIBUTE_NORMAL;
        }
    }
    let ok2 = unsafe {
        SetFileInformationByHandle(file.as_raw_handle() as HANDLE, FileBasicInfo, &info as *const _ as *const _, std::mem::size_of::<FILE_BASIC_INFO>() as u32)
    };
    if ok2 == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
fn set_win_delete_on_close(file: &std::fs::File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::FILE_DISPOSITION_INFO;
    use windows_sys::Win32::Storage::FileSystem::FileDispositionInfo;
    use windows_sys::Win32::Storage::FileSystem::SetFileInformationByHandle;

    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle() as HANDLE,
            FileDispositionInfo,
            &info as *const _ as *const _,
            std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(windows)]
fn rename_handle_noreplace(file: &std::fs::File, dst_long_path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::FILE_RENAME_INFO;
    use windows_sys::Win32::Storage::FileSystem::FileRenameInfo;
    use windows_sys::Win32::Storage::FileSystem::SetFileInformationByHandle;

    let wide: Vec<u16> = dst_long_path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let header_size = std::mem::size_of::<FILE_RENAME_INFO>();
    let total_size = header_size + wide.len() * std::mem::size_of::<u16>();
    let mut buf = vec![0u8; total_size];
    unsafe {
        let info = buf.as_mut_ptr() as *mut FILE_RENAME_INFO;
        (*info).Anonymous.ReplaceIfExists = false;
        (*info).RootDirectory = std::ptr::null_mut();
        (*info).FileNameLength = ((wide.len() - 1) * std::mem::size_of::<u16>()) as u32;
        std::ptr::copy_nonoverlapping(wide.as_ptr(), (*info).FileName.as_mut_ptr(), wide.len());
        let ok = SetFileInformationByHandle(file.as_raw_handle() as HANDLE, FileRenameInfo, buf.as_ptr() as *const _, total_size as u32);
        if ok == 0 {
            let err = io::Error::last_os_error();
            if matches!(err.raw_os_error(), Some(80 | 183)) {
                return Err(io::Error::new(io::ErrorKind::AlreadyExists, err));
            }
            return Err(err);
        }
    }
    Ok(())
}

#[cfg(windows)]
fn open_and_verify_exclusive_windows(
    parent_dir: &Path,
    rel_path: &str,
    leaf: &str,
    expected_sha256: &str,
    expected_size: u64,
) -> Result<std::fs::File, GuardedOpError> {
    use std::io::Read;
    match exact_case_entry_name(parent_dir, leaf) {
        Ok(None) => return Err(GuardedOpError::ChangedAfterTurn(format!("{rel_path} is no longer present"))),
        Ok(Some(actual)) if actual != leaf => {
            return Err(GuardedOpError::CaseAliasConflict(format!("Windows case alias conflict on {rel_path}: found {actual}")));
        }
        Ok(Some(_)) => {}
        Err(e) if is_sharing_violation(&e) => return Err(GuardedOpError::SharingViolation(e.to_string())),
        Err(e) => return Err(GuardedOpError::Io(e.to_string())),
    }

    let target_long = to_long_path(&parent_dir.join(leaf));
    let mut file = open_win_for_rename(&target_long).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            GuardedOpError::ChangedAfterTurn(format!("{rel_path} vanished before restore"))
        } else if is_sharing_violation(&e) {
            GuardedOpError::SharingViolation(format!("{rel_path} is open in another process: {e}"))
        } else {
            GuardedOpError::Io(format!("open {rel_path}: {e}"))
        }
    })?;

    let meta = file.metadata().map_err(|e| GuardedOpError::Io(format!("stat {rel_path}: {e}")))?;
    if meta.file_type().is_symlink() || is_reparse_point(&meta) || !meta.is_file() {
        return Err(GuardedOpError::Unsafe(format!("{rel_path} is not a regular file")));
    }
    if meta.len() != expected_size {
        return Err(GuardedOpError::ChangedAfterTurn(format!("{rel_path} changed after this turn")));
    }
    let mut bytes = Vec::with_capacity(expected_size as usize);
    file.read_to_end(&mut bytes).map_err(|e| GuardedOpError::Io(format!("read {rel_path}: {e}")))?;
    if bytes.len() as u64 != expected_size || sha256_hex(&bytes) != expected_sha256 {
        return Err(GuardedOpError::ChangedAfterTurn(format!("{rel_path} changed after this turn")));
    }
    Ok(file)
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn replace_present_windows(
    root: &UndoRootIdentity,
    parent_dir: &Path,
    rel_path: &str,
    leaf: &str,
    stage_name: &str,
    stage_file_id: Option<OsFileId>,
    disp_name: &str,
    expected_sha256: &str,
    expected_size: u64,
    new_bytes: &[u8],
    new_mode: u32,
    before_place: Option<&BeforePlaceHook>,
    after_displace: Option<&AfterDisplaceHook>,
) -> Result<(), GuardedOpError> {
    let new_sha = sha256_hex(new_bytes);
    let new_size = new_bytes.len() as u64;

    if let Some(hook) = before_place {
        hook(rel_path, Path::new(&root.canonical_path));
    }

    // Acquire exclusive lock on live target & verify exact bytes while locked (zero TOCTOU!).
    let target_file = match open_and_verify_exclusive_windows(parent_dir, rel_path, leaf, expected_sha256, expected_size) {
        Ok(f) => f,
        Err(e) => {
            let _ = remove_verified_temp_file(parent_dir, stage_name, stage_file_id, &new_sha, new_size);
            return Err(e);
        }
    };

    // Clear readonly on locked target so rename/delete succeeds.
    let _ = set_win_readonly_handle(&target_file, false);
    let disp_long = to_long_path(&parent_dir.join(disp_name));
    if let Err(e) = rename_handle_noreplace(&target_file, &disp_long) {
        let _ = remove_verified_temp_file(parent_dir, stage_name, stage_file_id, &new_sha, new_size);
        return Err(if is_sharing_violation(&e) {
            GuardedOpError::SharingViolation(e.to_string())
        } else {
            GuardedOpError::Io(format!("displace {rel_path}: {e}"))
        });
    }

    // Test hook for simulating a hard crash right between displacement and placement.
    if let Some(hook) = after_displace
        && let Err(msg) = hook(rel_path, Path::new(&root.canonical_path))
    {
        drop(target_file);
        #[cfg(test)]
        return Err(GuardedOpError::SimulatedCrash(msg));
        #[cfg(not(test))]
        return Err(GuardedOpError::Io(msg));
    }

    match rename_noreplace_in_dir(parent_dir, stage_name, leaf, new_mode) {
        Ok(()) => {
            let _ = set_win_delete_on_close(&target_file);
            drop(target_file);
            let _ = fs_ops::sync_dir(&to_long_path(parent_dir));
            Ok(())
        }
        Err(e) => {
            let _ = remove_verified_temp_file(parent_dir, stage_name, stage_file_id, &new_sha, new_size);
            // Put original verified file back (no-replace, never overwriting a third file).
            // Never mark `target_file` delete-on-close if swap-back fails!
            let target_long = to_long_path(&parent_dir.join(leaf));
            let swap_back = rename_handle_noreplace(&target_file, &target_long);
            drop(target_file);
            if swap_back.is_err() {
                return Err(GuardedOpError::Unsafe(format!("{rel_path} was replaced concurrently during restore; displaced bytes preserved at {disp_name}")));
            }
            if e.kind() == io::ErrorKind::AlreadyExists {
                Err(GuardedOpError::ChangedAfterTurn(format!("{rel_path} was replaced concurrently")))
            } else {
                Err(GuardedOpError::Io(format!("place replacement for {rel_path}: {e}")))
            }
        }
    }
}

#[cfg(windows)]
fn remove_present_windows(parent_dir: &Path, rel_path: &str, leaf: &str, expected_sha256: &str, expected_size: u64) -> Result<(), GuardedOpError> {
    let target_file = open_and_verify_exclusive_windows(parent_dir, rel_path, leaf, expected_sha256, expected_size)?;
    let _ = set_win_readonly_handle(&target_file, false);
    set_win_delete_on_close(&target_file).map_err(|e| {
        if is_sharing_violation(&e) { GuardedOpError::SharingViolation(e.to_string()) } else { GuardedOpError::Io(format!("delete {rel_path}: {e}")) }
    })?;
    drop(target_file);
    Ok(())
}

#[cfg(unix)]
fn rename_noreplace_in_dir(parent_dir: &Path, from_name: &str, to_name: &str, _mode: u32) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::io::AsRawFd;

    let dir_fd = open_unix_dir_nofollow(parent_dir)?;
    let c_from = CString::new(from_name.as_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "nul in name"))?;
    let c_to = CString::new(to_name.as_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "nul in name"))?;

    #[cfg(target_os = "linux")]
    {
        const RENAME_NOREPLACE: libc::c_uint = 1;
        let rc = unsafe { libc::syscall(libc::SYS_renameat2, dir_fd.as_raw_fd(), c_from.as_ptr(), dir_fd.as_raw_fd(), c_to.as_ptr(), RENAME_NOREPLACE) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EEXIST) {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, err));
        }
        if !matches!(err.raw_os_error(), Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP)) {
            return Err(err);
        }
    }

    #[cfg(target_os = "macos")]
    {
        const RENAME_EXCL: libc::c_uint = 0x0000_0004;
        let from_full =
            CString::new(parent_dir.join(from_name).as_os_str().as_encoded_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "nul in path"))?;
        let to_full =
            CString::new(parent_dir.join(to_name).as_os_str().as_encoded_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "nul in path"))?;
        let rc = unsafe { libc::renamex_np(from_full.as_ptr(), to_full.as_ptr(), RENAME_EXCL) };
        if rc == 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EEXIST) {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, err));
        }
        if !matches!(err.raw_os_error(), Some(libc::ENOSYS | libc::ENOTSUP | libc::EINVAL)) {
            return Err(err);
        }
    }

    // POSIX atomic no-replace fallback: linkat + unlinkat (linkat NEVER replaces an existing entry).
    let rc = unsafe { libc::linkat(dir_fd.as_raw_fd(), c_from.as_ptr(), dir_fd.as_raw_fd(), c_to.as_ptr(), 0) };
    if rc != 0 {
        let err = io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EEXIST) {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, err));
        }
        return Err(err);
    }
    let _ = unsafe { libc::unlinkat(dir_fd.as_raw_fd(), c_from.as_ptr(), 0) };
    Ok(())
}

#[cfg(unix)]
fn rename_exchange_in_dir(parent_dir: &Path, a_name: &str, b_name: &str) -> io::Result<bool> {
    #[cfg(target_os = "linux")]
    {
        use std::ffi::CString;
        use std::os::unix::io::AsRawFd;

        let dir_fd = open_unix_dir_nofollow(parent_dir)?;
        let c_a = CString::new(a_name.as_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "nul in name"))?;
        let c_b = CString::new(b_name.as_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "nul in name"))?;
        const RENAME_EXCHANGE: libc::c_uint = 2;
        let rc = unsafe { libc::syscall(libc::SYS_renameat2, dir_fd.as_raw_fd(), c_a.as_ptr(), dir_fd.as_raw_fd(), c_b.as_ptr(), RENAME_EXCHANGE) };
        if rc == 0 {
            return Ok(true);
        }
        let err = io::Error::last_os_error();
        if matches!(err.raw_os_error(), Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP)) {
            return Ok(false);
        }
        Err(err)
    }
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;

        const RENAME_SWAP: libc::c_uint = 0x0000_0002;
        let a_full = CString::new(parent_dir.join(a_name).as_os_str().as_encoded_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "nul"))?;
        let b_full = CString::new(parent_dir.join(b_name).as_os_str().as_encoded_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "nul"))?;
        let rc = unsafe { libc::renamex_np(a_full.as_ptr(), b_full.as_ptr(), RENAME_SWAP) };
        if rc == 0 {
            return Ok(true);
        }
        let err = io::Error::last_os_error();
        if matches!(err.raw_os_error(), Some(libc::ENOSYS | libc::ENOTSUP | libc::EINVAL)) {
            return Ok(false);
        }
        Err(err)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (parent_dir, a_name, b_name);
        Ok(false)
    }
}

#[cfg(unix)]
fn open_unix_dir_nofollow(path: &Path) -> io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW).open(path)
}

#[cfg(unix)]
#[allow(clippy::too_many_arguments)]
fn replace_present_unix(
    root: &UndoRootIdentity,
    parent_dir: &Path,
    rel_path: &str,
    leaf: &str,
    stage_name: &str,
    stage_file_id: Option<OsFileId>,
    expected_sha256: &str,
    expected_size: u64,
    new_bytes: &[u8],
    new_mode: u32,
    before_place: Option<&BeforePlaceHook>,
    after_displace: Option<&AfterDisplaceHook>,
) -> Result<(), GuardedOpError> {
    let new_sha = sha256_hex(new_bytes);
    let new_size = new_bytes.len() as u64;
    let _ = new_mode;

    // Verify live before exchange.
    match inspect_live_meta(root, rel_path, expected_size.max(super::recovery::RECOVERY_MAX_FILE_BYTES)) {
        LiveInspectMeta::RegularFile { sha256, size, .. } if sha256 == expected_sha256 && size == expected_size => {}
        LiveInspectMeta::Unsafe(d) => {
            let _ = remove_verified_temp_file(parent_dir, stage_name, stage_file_id, &new_sha, new_size);
            return Err(GuardedOpError::Unsafe(d));
        }
        _ => {
            let _ = remove_verified_temp_file(parent_dir, stage_name, stage_file_id, &new_sha, new_size);
            return Err(GuardedOpError::ChangedAfterTurn(format!("{rel_path} changed after this turn")));
        }
    }

    if let Some(hook) = before_place {
        hook(rel_path, Path::new(&root.canonical_path));
    }

    let stage_path = parent_dir.join(stage_name);
    let leaf_path = parent_dir.join(leaf);
    match rename_exchange_in_dir(parent_dir, stage_name, leaf) {
        Ok(true) => {
            // `stage_path` now holds the displaced live file: verify it matched `expected_sha256`!
            let displaced = read_regular_nofollow_with_id(&stage_path, expected_size.max(super::recovery::RECOVERY_MAX_FILE_BYTES)).ok();
            let matched_id =
                displaced.as_ref().filter(|(b, _, _)| b.len() as u64 == expected_size && sha256_hex(b) == expected_sha256).and_then(|(_, _, id)| *id);
            if let Some(disp_id) = matched_id {
                if let Some(hook) = after_displace
                    && let Err(msg) = hook(rel_path, Path::new(&root.canonical_path))
                {
                    #[cfg(test)]
                    return Err(GuardedOpError::SimulatedCrash(msg));
                    #[cfg(not(test))]
                    return Err(GuardedOpError::Io(msg));
                }
                let _ = remove_verified_temp_file(parent_dir, stage_name, Some(disp_id), expected_sha256, expected_size);
                let _ = fs_ops::sync_dir(parent_dir);
                Ok(())
            } else {
                // Concurrent user edit raced our swap! Only swap back if `leaf` still holds OUR
                // staged object (`stage_file_id` + `new_bytes`), and NEVER unlink `stage_name`
                // unless swap-back succeeded AND `stage_name` is proven to hold our staged object.
                let leaf_still_ours = read_regular_nofollow_with_id(&leaf_path, new_size)
                    .ok()
                    .is_some_and(|(b, _, id)| b.len() as u64 == new_size && sha256_hex(&b) == new_sha && stage_file_id.is_none_or(|sfid| id == Some(sfid)));
                if leaf_still_ours && matches!(rename_exchange_in_dir(parent_dir, stage_name, leaf), Ok(true)) {
                    if remove_verified_temp_file(parent_dir, stage_name, stage_file_id, &new_sha, new_size).is_ok() {
                        let _ = fs_ops::sync_dir(parent_dir);
                        return Err(GuardedOpError::ChangedAfterTurn(format!("{rel_path} changed concurrently during restore")));
                    }
                    // A second concurrent save reached `leaf` before our swap-back, so `stage_name`
                    // now holds that user save — NEVER unlink it!
                    let _ = fs_ops::sync_dir(parent_dir);
                    return Err(GuardedOpError::Unsafe(format!("{rel_path} changed twice concurrently during restore; user bytes preserved at {stage_name}")));
                }
                let _ = fs_ops::sync_dir(parent_dir);
                Err(GuardedOpError::Unsafe(format!("{rel_path} changed concurrently during restore; displaced user bytes preserved at {stage_name}")))
            }
        }
        Ok(false) => {
            let _ = remove_verified_temp_file(parent_dir, stage_name, stage_file_id, &new_sha, new_size);
            Err(GuardedOpError::Unsafe(format!("filesystem does not support atomic exchange on {rel_path}")))
        }
        Err(e) => {
            let _ = remove_verified_temp_file(parent_dir, stage_name, stage_file_id, &new_sha, new_size);
            Err(GuardedOpError::Io(format!("exchange {rel_path}: {e}")))
        }
    }
}

#[cfg(unix)]
fn remove_present_unix(
    parent_dir: &Path,
    rel_path: &str,
    leaf: &str,
    disp_name: &str,
    expected_sha256: &str,
    expected_size: u64,
) -> Result<(), GuardedOpError> {
    let target = parent_dir.join(leaf);
    let (bytes, _, _) = read_regular_nofollow_with_id(&target, expected_size.max(super::recovery::RECOVERY_MAX_FILE_BYTES)).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            GuardedOpError::ChangedAfterTurn(format!("{rel_path} is no longer present"))
        } else {
            GuardedOpError::Io(format!("read {rel_path}: {e}"))
        }
    })?;
    if bytes.len() as u64 != expected_size || sha256_hex(&bytes) != expected_sha256 {
        return Err(GuardedOpError::ChangedAfterTurn(format!("{rel_path} changed after this turn")));
    }
    let disp_path = parent_dir.join(disp_name);
    rename_noreplace_in_dir(parent_dir, leaf, disp_name, 0o644).map_err(|e| GuardedOpError::Io(format!("displace {rel_path} for removal: {e}")))?;
    let verified_id = read_regular_nofollow_with_id(&disp_path, expected_size.max(super::recovery::RECOVERY_MAX_FILE_BYTES))
        .ok()
        .filter(|(b, _, _)| b.len() as u64 == expected_size && sha256_hex(b) == expected_sha256)
        .and_then(|(_, _, id)| id);
    if let Some(disp_id) = verified_id {
        remove_verified_temp_file(parent_dir, disp_name, Some(disp_id), expected_sha256, expected_size)
            .map_err(|e| GuardedOpError::Io(format!("unlink verified displaced {rel_path}: {e}")))?;
        Ok(())
    } else {
        if rename_noreplace_in_dir(parent_dir, disp_name, leaf, 0o644).is_err() {
            return Err(GuardedOpError::Unsafe(format!("{rel_path} changed concurrently during removal; displaced user bytes preserved at {disp_name}")));
        }
        Err(GuardedOpError::ChangedAfterTurn(format!("{rel_path} changed concurrently during removal")))
    }
}
