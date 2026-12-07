//! Platform-safe filesystem primitives for crash-safe undo-to-point.
//!
//! Every function here performs blocking OS file I/O and MUST only be invoked inside a
//! [`ReviewDisk`](crate::turn_review::ports::ReviewDisk) lane job (`interactive_io` for reads,
//! `durability_io` for writes).
//!
//! Safety guarantees:
//! - Root identity verified by OS `(volume/dev, file_id/ino)` opened without following links.
//! - Component-by-component walk forbidding symlinks / reparse points and cross-volume traversal.
//! - Never overwrites user bytes:
//!   - Windows (NTFS/ReFS): opens existing target with `FILE_SHARE_READ` (denying write and
//!     delete/rename), verifies identity + full SHA-256 through the locked handle, displaces that
//!     exact handle via `SetFileInformationByHandle(FileRenameInfo, ReplaceIfExists=FALSE)`, and
//!     places any new image with `ReplaceIfExists=FALSE`.
//!   - Linux: uses `openat(O_NOFOLLOW)` + `renameat2(RENAME_EXCHANGE)` (or `RENAME_NOREPLACE`
//!     displace + `RENAME_NOREPLACE`/`linkat` place), verifies the displaced object's SHA-256 and
//!     restores it if a concurrent save raced installation.
//!   - macOS: uses `openat(O_NOFOLLOW)` + `renameatx_np(RENAME_SWAP)` / `RENAME_EXCL` with the
//!     same post-swap verification and restore-on-race behavior.
//!   - Filesystems incapable of protecting replacement or refusing a new arrival are refused.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "blocking filesystem primitives invoked exclusively inside ReviewDisk lane jobs")]

#[cfg(unix)]
use std::fs::File;
use std::io;
use std::io::Write;
use std::path::Path;

use mixdog_core_api::turn_review::UndoPathClass;
use mixdog_core_api::turn_review::UndoRootIdentity;
use mixdog_core_api::turn_review::UndoToPointError;
#[cfg(any(unix, test))]
use mixdog_core_api::turn_review::UndoToPointRefusal;
#[cfg(any(unix, test))]
use mixdog_core_api::turn_review::UndoToPointRefusalReason;
#[cfg(unix)]
use sha2::Digest;
#[cfg(unix)]
use sha2::Sha256;

use super::manifest::OsFileId;
use super::manifest::PathEvidence;
use super::manifest::PathPlan;
use super::manifest::StoredImage;
use super::manifest::blob_path;
use super::manifest::evidence_dir;
use super::manifest::evidence_path;
use super::manifest::install_disp_name;
use super::manifest::install_stage_name;
use super::manifest::rollback_disp_name;
use super::manifest::rollback_stage_name;
use super::manifest::sha256_hex;
use crate::turn_review::patch::safe_change_path;

/// Optional per-instance test hooks for deterministic crash injection and racing-save tests.
#[cfg(test)]
#[derive(Default)]
pub struct UndoTestHooks {
    pub fail_after_first_fs_effect: std::sync::atomic::AtomicBool,
    pub fail_after_path_installed: std::sync::Mutex<Option<String>>,
    pub fail_before_first_review_update: std::sync::atomic::AtomicBool,
    pub fail_after_review_update: std::sync::Mutex<Option<String>>,
    pub fail_after_first_rollback_fs_effect: std::sync::atomic::AtomicBool,
    pub fail_after_rollback_path: std::sync::Mutex<Option<String>>,
    pub before_install_path: std::sync::Mutex<Option<(String, std::sync::Arc<dyn Fn(&Path) + Send + Sync>)>>,
    pub before_install_place: std::sync::Mutex<Option<(String, std::sync::Arc<dyn Fn(&Path) + Send + Sync>)>>,
    first_fs_effect_fired: std::sync::atomic::AtomicBool,
    first_rollback_fs_effect_fired: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl UndoTestHooks {
    pub fn trigger_first_fs_effect(&self) -> Result<(), UndoToPointError> {
        use std::sync::atomic::Ordering;
        if self.fail_after_first_fs_effect.load(Ordering::SeqCst) && !self.first_fs_effect_fired.swap(true, Ordering::SeqCst) {
            return Err(UndoToPointError::Io { detail: "injected crash: after first filesystem effect".into() });
        }
        Ok(())
    }

    pub fn trigger_after_path_installed(&self, rel_path: &str) -> Result<(), UndoToPointError> {
        let target = self.fail_after_path_installed.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if target.as_deref() == Some(rel_path) {
            return Err(UndoToPointError::Io { detail: format!("injected crash: after path installed ({rel_path})") });
        }
        Ok(())
    }

    pub fn trigger_before_first_review_update(&self) -> Result<(), UndoToPointError> {
        use std::sync::atomic::Ordering;
        if self.fail_before_first_review_update.load(Ordering::SeqCst) {
            return Err(UndoToPointError::Io { detail: "injected crash: before first review update".into() });
        }
        Ok(())
    }

    pub fn trigger_after_review_update(&self, checkpoint_id: &str) -> Result<(), UndoToPointError> {
        let target = self.fail_after_review_update.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if target.as_deref() == Some(checkpoint_id) {
            return Err(UndoToPointError::Io { detail: format!("injected crash: after review update ({checkpoint_id})") });
        }
        Ok(())
    }

    pub fn trigger_first_rollback_fs_effect(&self) -> Result<(), UndoToPointError> {
        use std::sync::atomic::Ordering;
        if self.fail_after_first_rollback_fs_effect.load(Ordering::SeqCst) && !self.first_rollback_fs_effect_fired.swap(true, Ordering::SeqCst) {
            return Err(UndoToPointError::Io { detail: "injected crash: after first rollback filesystem effect".into() });
        }
        Ok(())
    }

    pub fn trigger_after_rollback_path(&self, rel_path: &str) -> Result<(), UndoToPointError> {
        let target = self.fail_after_rollback_path.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if target.as_deref() == Some(rel_path) {
            return Err(UndoToPointError::Io { detail: format!("injected crash: after rollback path ({rel_path})") });
        }
        Ok(())
    }

    pub fn run_before_install_path(&self, rel_path: &str, root: &Path) {
        let cb = {
            let guard = self.before_install_path.lock().unwrap_or_else(|e| e.into_inner());
            guard.as_ref().filter(|(p, _)| p == rel_path).map(|(_, f)| f.clone())
        };
        if let Some(cb) = cb {
            cb(root);
        }
    }

    pub fn run_before_install_place(&self, rel_path: &str, root: &Path) {
        let cb = {
            let guard = self.before_install_place.lock().unwrap_or_else(|e| e.into_inner());
            guard.as_ref().filter(|(p, _)| p == rel_path).map(|(_, f)| f.clone())
        };
        if let Some(cb) = cb {
            cb(root);
        }
    }
}

#[cfg(not(test))]
#[derive(Default)]
pub struct UndoTestHooks;

#[cfg(not(test))]
impl UndoTestHooks {
    #[inline]
    pub fn trigger_first_fs_effect(&self) -> Result<(), UndoToPointError> {
        Ok(())
    }
    #[inline]
    pub fn trigger_after_path_installed(&self, _rel_path: &str) -> Result<(), UndoToPointError> {
        Ok(())
    }
    #[inline]
    pub fn trigger_before_first_review_update(&self) -> Result<(), UndoToPointError> {
        Ok(())
    }
    #[inline]
    pub fn trigger_after_review_update(&self, _checkpoint_id: &str) -> Result<(), UndoToPointError> {
        Ok(())
    }
    #[inline]
    pub fn trigger_first_rollback_fs_effect(&self) -> Result<(), UndoToPointError> {
        Ok(())
    }
    #[inline]
    pub fn trigger_after_rollback_path(&self, _rel_path: &str) -> Result<(), UndoToPointError> {
        Ok(())
    }
    #[inline]
    pub fn run_before_install_path(&self, _rel_path: &str, _root: &Path) {}
    #[inline]
    pub fn run_before_install_place(&self, _rel_path: &str, _root: &Path) {}
}

/// Result of read-only inspection of one workspace path.
#[derive(Clone, Debug)]
pub enum WorkspaceInspect {
    Absent,
    RegularFile { bytes: Vec<u8>, sha256: String, size: u64, mode: u32, file_id: OsFileId },
    Unsafe(String),
}

#[derive(Clone, Debug)]
pub enum FsCheckError {
    RootUnavailable(String),
    UnsafeFilesystem(String),
    UnsafePath(String),
    Io(String),
}

/// Flush a directory's entries to disk.
/// On Windows, directories cannot reliably be flushed with `FlushFileBuffers` so permission/unsupported
/// errors remain best-effort. On Unix, every open or `fsync` error fails the operation.
pub fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
        match std::fs::OpenOptions::new().read(true).write(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(dir) {
            Ok(f) => match f.sync_all() {
                Ok(()) => Ok(()),
                Err(e) if matches!(e.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput) => Ok(()),
                Err(e) => Err(e),
            },
            Err(e) if matches!(e.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput) => Ok(()),
            Err(e) => Err(e),
        }
    }
    #[cfg(unix)]
    {
        File::open(dir)?.sync_all()
    }
}

#[cfg(any(windows, test))]
pub const WIN_DRIVE_REMOVABLE: u32 = 2;
#[cfg(any(windows, test))]
pub const WIN_DRIVE_FIXED: u32 = 3;
#[cfg(any(windows, test))]
pub const WIN_DRIVE_REMOTE: u32 = 4;
#[cfg(test)]
pub const WIN_DRIVE_CDROM: u32 = 5;

/// Platform-neutral Windows volume eligibility check: refuse mapped/network drives by drive type
/// (`DRIVE_REMOTE`) and UNC paths even when the remote server reports `"NTFS"`, and accept only
/// local `NTFS` / `ReFS` disks (`DRIVE_FIXED` or `DRIVE_REMOVABLE`).
#[cfg(any(windows, test))]
pub fn check_windows_volume_eligibility(final_path: &str, drive_type: u32, fs_name: &str) -> Result<(), FsCheckError> {
    if drive_type == WIN_DRIVE_REMOTE {
        return Err(FsCheckError::UnsafeFilesystem(
            "mapped or network drive (DRIVE_REMOTE) cannot protect verified objects through replacement; refusing file mode".into(),
        ));
    }
    if !matches!(drive_type, WIN_DRIVE_FIXED | WIN_DRIVE_REMOVABLE) {
        return Err(FsCheckError::UnsafeFilesystem(format!("drive type {drive_type} is not a local disk; refusing file mode")));
    }
    if final_path.starts_with(r"\\") {
        return Err(FsCheckError::UnsafeFilesystem("network UNC path cannot protect verified objects through replacement; refusing file mode".into()));
    }
    if !matches!(fs_name, "NTFS" | "ReFS") {
        return Err(FsCheckError::UnsafeFilesystem(format!("filesystem '{fs_name}' cannot protect verified objects through replacement; refusing file mode")));
    }
    Ok(())
}

/// Platform-neutral Linux `fstatfs().f_type` eligibility allowlist.
/// Accepted local POSIX filesystems: ext2/ext3/ext4 (`0xef53`), XFS (`0x58465342`),
/// Btrfs (`0x9123683e`), tmpfs (`0x01021994`), F2FS (`0xf2f52010`), ZFS (`0x2fc12fc1`),
/// bcachefs (`0xca451a4e`). All FUSE mounts (`0x65735546`), 9P/WSL drvfs (`0x01021997`),
/// SMB/CIFS/SMB2, NFS, Ceph, AFS, FAT/exFAT, virtiofs, overlayfs, and other foreign mounts are refused.
#[cfg(any(target_os = "linux", test))]
pub fn check_linux_fs_magic(f_type: u64) -> Result<(), FsCheckError> {
    const EXT_SUPER_MAGIC: u64 = 0xef53;
    const XFS_SUPER_MAGIC: u64 = 0x5846_5342;
    const BTRFS_SUPER_MAGIC: u64 = 0x9123_683e;
    const TMPFS_MAGIC: u64 = 0x0102_1994;
    const F2FS_SUPER_MAGIC: u64 = 0xf2f5_2010;
    const ZFS_SUPER_MAGIC: u64 = 0x2fc1_2fc1;
    const BCACHEFS_SUPER_MAGIC: u64 = 0xca45_1a4e;
    if matches!(f_type, EXT_SUPER_MAGIC | XFS_SUPER_MAGIC | BTRFS_SUPER_MAGIC | TMPFS_MAGIC | F2FS_SUPER_MAGIC | ZFS_SUPER_MAGIC | BCACHEFS_SUPER_MAGIC) {
        Ok(())
    } else {
        Err(FsCheckError::UnsafeFilesystem(format!(
            "filesystem magic 0x{f_type:x} is not an accepted local POSIX filesystem (FUSE/network/foreign mounts are refused); refusing file mode"
        )))
    }
}

#[cfg(any(target_os = "macos", test))]
pub const MACOS_MNT_LOCAL: u32 = 0x0000_1000;

/// Platform-neutral macOS `fstatfs()` eligibility check: requires `MNT_LOCAL` and `apfs` or `hfs`.
/// Refuses all FUSE (`macfuse`/`osxfuse`/`fusefs`) and network mounts (`smbfs`/`nfs`/`webdav`/`afpfs`).
#[cfg(any(target_os = "macos", test))]
pub fn check_macos_fs_eligibility(f_flags: u32, fs_type_name: &str) -> Result<(), FsCheckError> {
    if f_flags & MACOS_MNT_LOCAL == 0 {
        return Err(FsCheckError::UnsafeFilesystem(format!(
            "non-local mount '{fs_type_name}' (missing MNT_LOCAL) cannot guarantee safe object replacement; refusing file mode"
        )));
    }
    if !matches!(fs_type_name, "apfs" | "hfs") {
        return Err(FsCheckError::UnsafeFilesystem(format!(
            "filesystem '{fs_type_name}' is not an accepted local macOS filesystem (FUSE/network/foreign mounts are refused); refusing file mode"
        )));
    }
    Ok(())
}

/// Atomically write `bytes` to `path` via a unique sibling temp file, `sync_all`, rename, and `sync_dir`.
pub fn write_durable_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no parent"))?;
    std::fs::create_dir_all(parent)?;
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    let seq = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    name.push(format!(".tmp-{}-{seq:x}", std::process::id()));
    let tmp = parent.join(name);
    {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    sync_dir(parent)?;
    Ok(())
}

/// Write a content-addressed blob under `<op_dir>/blobs/<sha256>` if not already present,
/// flushing the blob contents. Caller flushes the `blobs` directory after writing all blobs.
pub fn write_blob_durable(op_dir: &Path, sha256: &str, bytes: &[u8]) -> io::Result<()> {
    let path = blob_path(op_dir, sha256);
    if path.exists() {
        return Ok(());
    }
    write_durable_atomic(&path, bytes)
}

/// Read and SHA-256-verify a blob from operation-owned storage.
pub fn read_verified_blob(op_dir: &Path, image: &StoredImage) -> Result<Option<(Vec<u8>, u32)>, UndoToPointError> {
    match image {
        StoredImage::Absent => Ok(None),
        StoredImage::RegularFile { sha256, size, mode, blob } => {
            let path = blob_path(op_dir, blob);
            let bytes = std::fs::read(&path).map_err(|e| UndoToPointError::CorruptManifest {
                operation_id: op_dir.display().to_string(),
                detail: format!("missing or unreadable blob {blob}: {e}"),
            })?;
            if bytes.len() as u64 != *size || sha256_hex(&bytes) != *sha256 {
                return Err(UndoToPointError::CorruptManifest {
                    operation_id: op_dir.display().to_string(),
                    detail: format!("blob {blob} checksum or size mismatch"),
                });
            }
            Ok(Some((bytes, *mode)))
        }
    }
}

pub fn load_evidence(op_dir: &Path, slot_id: &str) -> Result<Option<PathEvidence>, UndoToPointError> {
    let path = evidence_path(op_dir, slot_id);
    match std::fs::read(&path) {
        Ok(bytes) => {
            let ev: PathEvidence = serde_json::from_slice(&bytes).map_err(|e| UndoToPointError::Io { detail: format!("corrupt evidence {slot_id}: {e}") })?;
            Ok(Some(ev))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(UndoToPointError::Io { detail: format!("read evidence {slot_id}: {e}") }),
    }
}

pub fn save_evidence(op_dir: &Path, ev: &PathEvidence) -> Result<(), UndoToPointError> {
    std::fs::create_dir_all(evidence_dir(op_dir)).map_err(|e| UndoToPointError::Io { detail: format!("create evidence dir: {e}") })?;
    let bytes = serde_json::to_vec(ev).map_err(|e| UndoToPointError::Io { detail: format!("serialize evidence: {e}") })?;
    write_durable_atomic(&evidence_path(op_dir, &ev.slot_id), &bytes).map_err(|e| UndoToPointError::Io { detail: format!("write evidence: {e}") })
}

fn split_validated_components(rel_path: &str) -> Result<Vec<String>, FsCheckError> {
    let clean = safe_change_path(rel_path).ok_or_else(|| FsCheckError::UnsafePath(format!("unsafe relative path: {rel_path}")))?;
    Ok(clean.split('/').map(str::to_owned).collect())
}

fn mode_matches(actual: u32, expected: u32) -> bool {
    #[cfg(windows)]
    {
        (actual & 0o222 == 0) == (expected & 0o222 == 0)
    }
    #[cfg(unix)]
    {
        (actual & 0o777) == (expected & 0o777)
    }
}

fn image_matches_inspect(inspect: &WorkspaceInspect, image: &StoredImage) -> bool {
    match (inspect, image) {
        (WorkspaceInspect::Absent, StoredImage::Absent) => true,
        (WorkspaceInspect::RegularFile { sha256, size, mode, .. }, StoredImage::RegularFile { sha256: exp_sha, size: exp_size, mode: exp_mode, .. }) => {
            sha256 == exp_sha && size == exp_size && mode_matches(*mode, *exp_mode)
        }
        _ => false,
    }
}

#[derive(Clone, Debug)]
pub struct SiblingInspect {
    pub rel_path: String,
    pub state: WorkspaceInspect,
}

#[derive(Clone, Debug)]
pub struct SiblingInspects {
    pub install_stage: SiblingInspect,
    pub install_disp: SiblingInspect,
    pub rollback_stage: SiblingInspect,
    pub rollback_disp: SiblingInspect,
}

fn target_file_id_of(inspect: &WorkspaceInspect) -> Option<OsFileId> {
    match inspect {
        WorkspaceInspect::RegularFile { file_id, .. } => Some(*file_id),
        _ => None,
    }
}

fn is_install_stage_expected(plan: &PathPlan, evidence: Option<&PathEvidence>, target: &WorkspaceInspect, stage: &WorkspaceInspect) -> bool {
    match stage {
        WorkspaceInspect::Absent => true,
        WorkspaceInspect::Unsafe(_) => false,
        WorkspaceInspect::RegularFile { file_id, .. } => {
            let staged_fid = evidence.and_then(|e| e.install_staged_file_id);
            let target_has_staged = staged_fid.is_some() && target_file_id_of(target) == staged_fid;
            if target_has_staged {
                // Our staged file is already at `target`; whatever sits in `install_stage` was
                // swapped out of `target` and is only expected if it matches `plan.initial`.
                matches!(plan.initial, StoredImage::RegularFile { .. }) && image_matches_inspect(stage, &plan.initial)
            } else {
                let matches_unswapped_stage = staged_fid.is_none_or(|sfid| sfid == *file_id) && image_matches_inspect(stage, &plan.desired);
                let matches_displaced_initial = matches!(plan.initial, StoredImage::RegularFile { .. }) && image_matches_inspect(stage, &plan.initial);
                matches_unswapped_stage || matches_displaced_initial
            }
        }
    }
}

fn is_rollback_stage_expected(plan: &PathPlan, evidence: Option<&PathEvidence>, target: &WorkspaceInspect, stage: &WorkspaceInspect) -> bool {
    match stage {
        WorkspaceInspect::Absent => true,
        WorkspaceInspect::Unsafe(_) => false,
        WorkspaceInspect::RegularFile { file_id, .. } => {
            let staged_fid = evidence.and_then(|e| e.rollback_staged_file_id);
            let target_has_staged = staged_fid.is_some() && target_file_id_of(target) == staged_fid;
            if target_has_staged {
                matches!(plan.desired, StoredImage::RegularFile { .. }) && image_matches_inspect(stage, &plan.desired)
            } else {
                let matches_unswapped_stage = staged_fid.is_none_or(|sfid| sfid == *file_id) && image_matches_inspect(stage, &plan.initial);
                let matches_displaced_desired = matches!(plan.desired, StoredImage::RegularFile { .. }) && image_matches_inspect(stage, &plan.desired);
                matches_unswapped_stage || matches_displaced_desired
            }
        }
    }
}

/// Returns the relative path of any hidden stage/displacement sibling that does not match the
/// expected operation-owned content (e.g. a concurrent user save displaced by a Unix swap right
/// before a crash or race-repair conflict). Such a file must never be unlinked or silently hidden.
pub fn unexpected_displaced_sibling<'a>(
    plan: &PathPlan,
    evidence: Option<&PathEvidence>,
    target: &WorkspaceInspect,
    siblings: &'a SiblingInspects,
) -> Option<&'a str> {
    if !is_install_stage_expected(plan, evidence, target, &siblings.install_stage.state) {
        return Some(&siblings.install_stage.rel_path);
    }
    if !matches!(siblings.install_disp.state, WorkspaceInspect::Absent)
        && !(matches!(plan.initial, StoredImage::RegularFile { .. }) && image_matches_inspect(&siblings.install_disp.state, &plan.initial))
    {
        return Some(&siblings.install_disp.rel_path);
    }
    if !is_rollback_stage_expected(plan, evidence, target, &siblings.rollback_stage.state) {
        return Some(&siblings.rollback_stage.rel_path);
    }
    if !matches!(siblings.rollback_disp.state, WorkspaceInspect::Absent)
        && !(matches!(plan.desired, StoredImage::RegularFile { .. }) && image_matches_inspect(&siblings.rollback_disp.state, &plan.desired))
    {
        return Some(&siblings.rollback_disp.rel_path);
    }
    None
}

fn has_install_evidence(
    target: &WorkspaceInspect,
    install_disp: &WorkspaceInspect,
    install_stage: &WorkspaceInspect,
    evidence: Option<&PathEvidence>,
    plan: &PathPlan,
) -> bool {
    if let Some(ev) = evidence
        && ev.rollback_completed
    {
        return false;
    }
    if let Some(ev) = evidence
        && ev.install_completed
    {
        return true;
    }
    match &plan.desired {
        StoredImage::RegularFile { .. } => {
            if let (WorkspaceInspect::RegularFile { file_id, .. }, Some(ev)) = (target, evidence)
                && ev.install_staged_file_id == Some(*file_id)
            {
                // If `install_stage` still exists after our staged file reached `target` (e.g. Unix
                // crash right after RENAME_EXCHANGE), install evidence holds ONLY if `install_stage`
                // matches `plan.initial` (never an unverified displaced user edit).
                if !matches!(install_stage, WorkspaceInspect::Absent) {
                    return matches!(plan.initial, StoredImage::RegularFile { .. }) && image_matches_inspect(install_stage, &plan.initial);
                }
                return true;
            }
            if matches!(plan.initial, StoredImage::RegularFile { .. })
                && (image_matches_inspect(install_disp, &plan.initial) || image_matches_inspect(install_stage, &plan.initial))
            {
                return true;
            }
            false
        }
        StoredImage::Absent => matches!(plan.initial, StoredImage::RegularFile { .. }) && image_matches_inspect(install_disp, &plan.initial),
    }
}

/// Platform-neutral classification from manifest, target inspection, all sibling artifacts, and
/// durable per-path evidence.
pub fn classify_path_state(plan: &PathPlan, evidence: Option<&PathEvidence>, target: &WorkspaceInspect, siblings: &SiblingInspects) -> UndoPathClass {
    if let Some(displaced_rel) = unexpected_displaced_sibling(plan, evidence, target, siblings) {
        return UndoPathClass::Neither { detail: format!("unexpected displaced user file preserved at {displaced_rel}; refusing to hide or unlink") };
    }
    if plan.is_noop() {
        return UndoPathClass::NoOp;
    }
    if let WorkspaceInspect::Unsafe(detail) = target {
        return UndoPathClass::Neither { detail: detail.clone() };
    }

    if matches!(target, WorkspaceInspect::Absent)
        && matches!(plan.desired, StoredImage::RegularFile { .. })
        && image_matches_inspect(&siblings.rollback_disp.state, &plan.desired)
    {
        return UndoPathClass::InFlightRollbackDisplaced;
    }

    if matches!(target, WorkspaceInspect::Absent)
        && matches!(plan.initial, StoredImage::RegularFile { .. })
        && matches!(plan.desired, StoredImage::RegularFile { .. })
        && image_matches_inspect(&siblings.install_disp.state, &plan.initial)
    {
        return UndoPathClass::InFlightInstallDisplaced;
    }

    if image_matches_inspect(target, &plan.desired) && has_install_evidence(target, &siblings.install_disp.state, &siblings.install_stage.state, evidence, plan)
    {
        return UndoPathClass::Desired;
    }

    if image_matches_inspect(target, &plan.initial) {
        return UndoPathClass::Initial;
    }

    let detail = if image_matches_inspect(target, &plan.desired) {
        "file matches desired bytes without operation installation evidence".to_owned()
    } else {
        "file on disk matches neither initial nor desired image".to_owned()
    };
    UndoPathClass::Neither { detail }
}

/// Returns `true` if the operation has touched (or may have touched before a crash) `plan.rel_path`,
/// and `false` only when durable evidence and sibling inspection prove the operation never altered
/// the workspace path.
pub fn path_was_touched_by_op_state(plan: &PathPlan, evidence: Option<&PathEvidence>, target: &WorkspaceInspect, siblings: &SiblingInspects) -> bool {
    if unexpected_displaced_sibling(plan, evidence, target, siblings).is_some() {
        return true;
    }
    if !matches!(siblings.install_disp.state, WorkspaceInspect::Absent)
        || !matches!(siblings.rollback_stage.state, WorkspaceInspect::Absent)
        || !matches!(siblings.rollback_disp.state, WorkspaceInspect::Absent)
    {
        return true;
    }
    let Some(ev) = evidence else {
        return !matches!(siblings.install_stage.state, WorkspaceInspect::Absent);
    };
    if ev.install_completed
        || ev.install_displaced_file_id.is_some()
        || ev.rollback_completed
        || ev.rollback_staged_file_id.is_some()
        || ev.rollback_displaced_file_id.is_some()
    {
        return true;
    }
    match ev.install_staged_file_id {
        None => !matches!(siblings.install_stage.state, WorkspaceInspect::Absent),
        Some(staged_fid) => {
            // If our staged file is still sitting untouched at `install_stage` (and not at `target`),
            // neither swap nor placement ever happened.
            let still_unswapped = target_file_id_of(target) != Some(staged_fid)
                && matches!(&siblings.install_stage.state, WorkspaceInspect::RegularFile { file_id, .. } if *file_id == staged_fid)
                && image_matches_inspect(&siblings.install_stage.state, &plan.desired);
            !still_unswapped
        }
    }
}

fn inspect_all_siblings(root: &UndoRootIdentity, op_tag: &str, plan: &PathPlan) -> SiblingInspects {
    let parent_rel = parent_rel_of(&plan.rel_path);
    let inspect_sibling = |name: String| -> SiblingInspect {
        let rel_path = if parent_rel.is_empty() { name } else { format!("{parent_rel}/{name}") };
        let state = inspect_path(root, &rel_path).unwrap_or(WorkspaceInspect::Absent);
        SiblingInspect { rel_path, state }
    };
    SiblingInspects {
        install_stage: inspect_sibling(install_stage_name(op_tag, &plan.slot_id)),
        install_disp: inspect_sibling(install_disp_name(op_tag, &plan.slot_id)),
        rollback_stage: inspect_sibling(rollback_stage_name(op_tag, &plan.slot_id)),
        rollback_disp: inspect_sibling(rollback_disp_name(op_tag, &plan.slot_id)),
    }
}

/// Classify one affected path strictly from the manifest, current workspace object, sibling
/// displacement artifacts, and per-path OS identity evidence (never a counter or card bit).
pub fn classify_path_on_disk(root: &UndoRootIdentity, op_dir: &Path, op_tag: &str, plan: &PathPlan) -> Result<UndoPathClass, UndoToPointError> {
    let evidence = load_evidence(op_dir, &plan.slot_id)?;
    let target = inspect_path(root, &plan.rel_path).map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })?;
    let siblings = inspect_all_siblings(root, op_tag, plan);
    Ok(classify_path_state(plan, evidence.as_ref(), &target, &siblings))
}

/// Whether `plan.rel_path` has been touched by this operation on disk.
pub fn path_was_touched_by_op(root: &UndoRootIdentity, op_dir: &Path, op_tag: &str, plan: &PathPlan) -> Result<bool, UndoToPointError> {
    let evidence = load_evidence(op_dir, &plan.slot_id)?;
    let target = inspect_path(root, &plan.rel_path).map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })?;
    let siblings = inspect_all_siblings(root, op_tag, plan);
    Ok(path_was_touched_by_op_state(plan, evidence.as_ref(), &target, &siblings))
}

/// Outcome of an atomic exchange attempt (`RENAME_EXCHANGE` / `RENAME_SWAP`).
#[cfg(any(unix, test))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwapOutcome {
    Swapped,
    Unsupported,
}

/// Platform-neutral directory operations driving Unix-style atomic exchange / noreplace replacement
/// and live race-repair verification. Exercised directly by unit tests on every OS.
#[cfg(any(unix, test))]
pub trait DirReplaceOps {
    fn inspect(&mut self, name: &str, label: &str) -> Result<WorkspaceInspect, FsCheckError>;
    fn rename_exchange(&mut self, a: &str, b: &str) -> Result<SwapOutcome, io::Error>;
    fn rename_noreplace(&mut self, from: &str, to: &str) -> Result<(), io::Error>;
    fn unlink(&mut self, name: &str) -> io::Result<()>;
    fn fsync_dir(&mut self) -> io::Result<()>;
}

#[cfg(any(unix, test))]
pub struct ReplaceRegularParams<'a> {
    pub leaf: &'a str,
    pub rel_path: &'a str,
    pub stage_name: &'a str,
    pub stage_rel: &'a str,
    pub disp_name: &'a str,
    pub disp_rel: &'a str,
    pub stage_fid: OsFileId,
    pub expected_old_sha: &'a str,
    pub expected_old_size: u64,
    pub expected_old_mode: u32,
    pub expected_new_sha: &'a str,
    pub expected_new_size: u64,
    pub expected_new_mode: u32,
    pub in_flight_displaced: bool,
    pub is_rollback: bool,
    pub root_path: &'a Path,
}

#[cfg(any(unix, test))]
fn is_already_exists_err(e: &io::Error) -> bool {
    if e.kind() == io::ErrorKind::AlreadyExists {
        return true;
    }
    #[cfg(unix)]
    {
        if e.raw_os_error() == Some(libc::EEXIST) {
            return true;
        }
    }
    false
}

#[cfg(any(unix, test))]
fn is_unsupported_err(e: &io::Error) -> bool {
    if e.kind() == io::ErrorKind::Unsupported {
        return true;
    }
    #[cfg(unix)]
    {
        if e.raw_os_error().is_some_and(|c| c == libc::ENOSYS || c == libc::EOPNOTSUPP || c == libc::ENOTSUP) {
            return true;
        }
    }
    false
}

#[cfg(any(unix, test))]
fn unsafe_replacement_refused(rel_path: &str, detail: String) -> UndoToPointError {
    UndoToPointError::Refused {
        refusals: vec![UndoToPointRefusal {
            checkpoint_id: String::new(),
            path: Some(rel_path.to_owned()),
            reason: UndoToPointRefusalReason::UnsafeReplacement,
            detail,
        }],
    }
}

/// Deterministically fold an OS volume UUID/fsid byte slice into a reboot-stable 64-bit volume id.
#[cfg(unix)]
pub(crate) fn fold_volume_uuid(bytes: &[u8]) -> u64 {
    let digest = Sha256::digest(bytes);
    let mut head = [0u8; 8];
    head.copy_from_slice(&digest[..8]);
    u64::from_le_bytes(head)
}

fn sorted_deepest_first(dirs: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for raw in dirs {
        let Some(safe) = safe_change_path(raw) else {
            continue;
        };
        if !out.iter().any(|existing| crate::turn_review::patch::exact_path_key(existing) == crate::turn_review::patch::exact_path_key(&safe)) {
            out.push(safe);
        }
    }
    out.sort_by(|a, b| b.split('/').count().cmp(&a.split('/').count()).then_with(|| b.cmp(a)));
    out
}

fn record_created_dirs(ev: &mut PathEvidence, newly_created: &[String]) {
    for dir in newly_created {
        if !ev.install_created_dirs.iter().any(|existing| crate::turn_review::patch::exact_path_key(existing) == crate::turn_review::patch::exact_path_key(dir))
        {
            ev.install_created_dirs.push(dir.clone());
        }
    }
}

#[cfg(any(unix, test))]
fn inspect_matches_staged(inspect: &WorkspaceInspect, stage_fid: OsFileId, sha: &str, size: u64, mode: u32) -> bool {
    matches!(
        inspect,
        WorkspaceInspect::RegularFile { sha256, size: sz, mode: m, file_id, .. }
            if *file_id == stage_fid && *sz == size && sha256 == sha && mode_matches(*m, mode)
    )
}

#[cfg(any(unix, test))]
fn inspect_matches_expected(inspect: &WorkspaceInspect, sha: &str, size: u64, mode: u32) -> Option<OsFileId> {
    match inspect {
        WorkspaceInspect::RegularFile { sha256, size: sz, mode: m, file_id, .. } if *sz == size && sha256 == sha && mode_matches(*m, mode) => Some(*file_id),
        _ => None,
    }
}

/// Platform-neutral Unix replacement & race-repair engine:
/// - Propagates every `fsync_dir` failure after placement/displacement.
/// - On a racing save during `rename_exchange`, swaps back only while `leaf` still holds our staged
///   object, and NEVER unlinks `stage_name` unless `stage_name` is re-verified as our staged object
///   (protecting against a second concurrent save racing the swap-back).
/// - Whenever a displaced user file cannot be safely restored to `leaf`, preserves it untouched and
///   reports its exact relative path in the `Conflict` detail.
#[cfg(any(unix, test))]
pub fn replace_regular_via_exchange<O: DirReplaceOps>(ops: &mut O, p: &ReplaceRegularParams<'_>, hooks: &UndoTestHooks) -> Result<OsFileId, UndoToPointError> {
    let unlink_verified_stage = |ops: &mut O| {
        if let Ok(insp) = ops.inspect(p.stage_name, p.stage_rel)
            && inspect_matches_staged(&insp, p.stage_fid, p.expected_new_sha, p.expected_new_size, p.expected_new_mode)
        {
            let _ = ops.unlink(p.stage_name);
        }
    };

    if p.in_flight_displaced {
        let disp_insp = ops.inspect(p.disp_name, p.disp_rel).map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })?;
        let Some(disp_fid) = inspect_matches_expected(&disp_insp, p.expected_old_sha, p.expected_old_size, p.expected_old_mode) else {
            unlink_verified_stage(ops);
            return Err(UndoToPointError::Conflict {
                path: p.rel_path.to_owned(),
                detail: format!("displaced object at {} no longer matches expected image; preserved untouched", p.disp_rel),
            });
        };
        if !p.is_rollback {
            hooks.run_before_install_place(p.rel_path, p.root_path);
        }
        if let Err(e) = ops.rename_noreplace(p.stage_name, p.leaf) {
            unlink_verified_stage(ops);
            return Err(if is_already_exists_err(&e) {
                UndoToPointError::Conflict { path: p.rel_path.to_owned(), detail: "new file arrived during replacement; refusing to overwrite".into() }
            } else if is_unsupported_err(&e) {
                unsafe_replacement_refused(p.rel_path, format!("atomic no-replace rename unsupported on {}: {e}", p.rel_path))
            } else {
                UndoToPointError::Io { detail: format!("place {}: {e}", p.rel_path) }
            });
        }
        ops.fsync_dir().map_err(|e| UndoToPointError::Io { detail: format!("fsync parent dir after placing {}: {e}", p.rel_path) })?;
        return Ok(disp_fid);
    }

    // Pre-verify current target before swapping so obvious conflicts never touch the directory.
    let pre = ops.inspect(p.leaf, p.rel_path).map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })?;
    if inspect_matches_expected(&pre, p.expected_old_sha, p.expected_old_size, p.expected_old_mode).is_none() {
        unlink_verified_stage(ops);
        return Err(UndoToPointError::Conflict { path: p.rel_path.to_owned(), detail: "file changed on disk before guarded replacement".into() });
    }

    if !p.is_rollback {
        hooks.run_before_install_place(p.rel_path, p.root_path);
    }

    // Prefer atomic exchange (`RENAME_EXCHANGE` / `RENAME_SWAP`): zero absent window and keeps
    // whatever was at `leaf` safely in `stage_name`.
    match ops.rename_exchange(p.stage_name, p.leaf) {
        Ok(SwapOutcome::Swapped) => {
            ops.fsync_dir().map_err(|e| UndoToPointError::Io { detail: format!("fsync parent dir after swap on {}: {e}", p.rel_path) })?;
            // Inspect what was atomically swapped out of `leaf` (now sitting at `stage_name`).
            let swapped_out = ops.inspect(p.stage_name, p.stage_rel).map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })?;
            if let Some(file_id) = inspect_matches_expected(&swapped_out, p.expected_old_sha, p.expected_old_size, p.expected_old_mode) {
                ops.rename_noreplace(p.stage_name, p.disp_name).map_err(|e| {
                    if is_unsupported_err(&e) {
                        unsafe_replacement_refused(p.rel_path, format!("atomic no-replace rename unsupported on {}: {e}", p.rel_path))
                    } else {
                        UndoToPointError::Io { detail: format!("record displaced {}: {e}", p.rel_path) }
                    }
                })?;
                ops.fsync_dir().map_err(|e| UndoToPointError::Io { detail: format!("fsync parent dir after displacing {}: {e}", p.rel_path) })?;
                if p.is_rollback {
                    hooks.trigger_first_rollback_fs_effect()?;
                } else {
                    hooks.trigger_first_fs_effect()?;
                }
                return Ok(file_id);
            }

            // A concurrent save raced right before our swap! Restore the user's file ONLY if `leaf`
            // still holds our staged object, and NEVER unlink `stage_name` without verifying that
            // our staged object came back (a second concurrent save may have raced the swap-back).
            let still_ours = ops
                .inspect(p.leaf, p.rel_path)
                .ok()
                .is_some_and(|insp| inspect_matches_staged(&insp, p.stage_fid, p.expected_new_sha, p.expected_new_size, p.expected_new_mode));
            if still_ours && matches!(ops.rename_exchange(p.stage_name, p.leaf), Ok(SwapOutcome::Swapped)) {
                let swapped_back = ops.inspect(p.stage_name, p.stage_rel);
                if let Ok(insp) = swapped_back
                    && inspect_matches_staged(&insp, p.stage_fid, p.expected_new_sha, p.expected_new_size, p.expected_new_mode)
                {
                    let _ = ops.unlink(p.stage_name);
                    ops.fsync_dir().map_err(|e| UndoToPointError::Io { detail: format!("fsync parent dir after race recovery on {}: {e}", p.rel_path) })?;
                    return Err(UndoToPointError::Conflict {
                        path: p.rel_path.to_owned(),
                        detail: "concurrent save raced installation; user bytes preserved".into(),
                    });
                }
                let _ = ops.fsync_dir();
                return Err(UndoToPointError::Conflict {
                    path: p.rel_path.to_owned(),
                    detail: format!("concurrent save raced recovery; preserved displaced user file at {}", p.stage_rel),
                });
            }

            Err(UndoToPointError::Conflict {
                path: p.rel_path.to_owned(),
                detail: format!("concurrent save raced installation; preserved displaced user file at {}", p.stage_rel),
            })
        }
        Ok(SwapOutcome::Unsupported) => {
            // Fallback: two-step displace (`RENAME_NOREPLACE`) + verify + place (`RENAME_NOREPLACE`).
            // If atomic no-replace rename is also unsupported, refuse cleanly without touching `leaf`.
            if let Err(e) = ops.rename_noreplace(p.leaf, p.disp_name) {
                unlink_verified_stage(ops);
                return Err(if is_unsupported_err(&e) {
                    unsafe_replacement_refused(p.rel_path, format!("atomic no-replace rename unsupported on {}: {e}", p.rel_path))
                } else {
                    UndoToPointError::Io { detail: format!("displace {}: {e}", p.rel_path) }
                });
            }
            ops.fsync_dir().map_err(|e| UndoToPointError::Io { detail: format!("fsync parent dir after displacing {}: {e}", p.rel_path) })?;
            if p.is_rollback {
                hooks.trigger_first_rollback_fs_effect()?;
            } else {
                hooks.trigger_first_fs_effect()?;
            }
            let disp_insp = ops.inspect(p.disp_name, p.disp_rel).map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })?;
            let Some(disp_fid) = inspect_matches_expected(&disp_insp, p.expected_old_sha, p.expected_old_size, p.expected_old_mode) else {
                // Put displaced file back (NO-REPLACE) and refuse; never unlink `disp_name` if a
                // second save arrived at `leaf`.
                let restored = ops.rename_noreplace(p.disp_name, p.leaf).is_ok();
                unlink_verified_stage(ops);
                let _ = ops.fsync_dir();
                let detail = if restored {
                    "concurrent save raced displacement; user bytes preserved".to_owned()
                } else {
                    format!("concurrent save raced displacement; preserved displaced user file at {}", p.disp_rel)
                };
                return Err(UndoToPointError::Conflict { path: p.rel_path.to_owned(), detail });
            };
            if let Err(e) = ops.rename_noreplace(p.stage_name, p.leaf) {
                unlink_verified_stage(ops);
                return Err(if is_already_exists_err(&e) {
                    UndoToPointError::Conflict { path: p.rel_path.to_owned(), detail: "new file arrived during replacement; refusing to overwrite".into() }
                } else if is_unsupported_err(&e) {
                    unsafe_replacement_refused(p.rel_path, format!("atomic no-replace rename unsupported on {}: {e}", p.rel_path))
                } else {
                    UndoToPointError::Io { detail: format!("place {}: {e}", p.rel_path) }
                });
            }
            ops.fsync_dir().map_err(|e| UndoToPointError::Io { detail: format!("fsync parent dir after placing {}: {e}", p.rel_path) })?;
            Ok(disp_fid)
        }
        Err(e) => {
            unlink_verified_stage(ops);
            Err(if e.kind() == io::ErrorKind::NotFound {
                UndoToPointError::Conflict {
                    path: p.rel_path.to_owned(),
                    detail: format!("expected file disappeared before atomic swap on {}: {e}", p.rel_path),
                }
            } else {
                UndoToPointError::Io { detail: format!("atomic swap failed on {}: {e}", p.rel_path) }
            })
        }
    }
}

fn parent_rel_of(rel_path: &str) -> &str {
    match rel_path.rsplit_once('/') {
        Some((parent, _)) => parent,
        None => "",
    }
}

fn leaf_name_of(rel_path: &str) -> &str {
    match rel_path.rsplit_once('/') {
        Some((_, leaf)) => leaf,
        None => rel_path,
    }
}

#[cfg(any(windows, test))]
fn is_missing_err(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory)
}

/// Remove any leftover stage/displacement workspace siblings for `plan`, preserving any displaced
/// file whose bytes/identity do not match expected operation-owned content so user bytes are never deleted.
pub fn reclaim_path_artifacts(root: &UndoRootIdentity, op_dir: &Path, op_tag: &str, plan: &PathPlan) -> (usize, Vec<String>) {
    let mut removed = 0usize;
    let mut preserved = Vec::new();
    let parent_rel = parent_rel_of(&plan.rel_path);
    let evidence = load_evidence(op_dir, &plan.slot_id).ok().flatten();
    let target = inspect_path(root, &plan.rel_path).unwrap_or(WorkspaceInspect::Absent);
    let siblings = inspect_all_siblings(root, op_tag, plan);

    let checks: [(&SiblingInspect, bool); 4] = [
        (&siblings.install_stage, is_install_stage_expected(plan, evidence.as_ref(), &target, &siblings.install_stage.state)),
        (&siblings.install_disp, matches!(plan.initial, StoredImage::RegularFile { .. }) && image_matches_inspect(&siblings.install_disp.state, &plan.initial)),
        (&siblings.rollback_stage, is_rollback_stage_expected(plan, evidence.as_ref(), &target, &siblings.rollback_stage.state)),
        (
            &siblings.rollback_disp,
            matches!(plan.desired, StoredImage::RegularFile { .. }) && image_matches_inspect(&siblings.rollback_disp.state, &plan.desired),
        ),
    ];

    for (sib, safe_to_remove) in checks {
        let WorkspaceInspect::RegularFile { file_id, ref sha256, size, .. } = sib.state else {
            if !matches!(sib.state, WorkspaceInspect::Absent) {
                preserved.push(sib.rel_path.clone());
            }
            continue;
        };
        if !safe_to_remove {
            preserved.push(sib.rel_path.clone());
            continue;
        }
        if remove_verified_sibling_file(root, parent_rel, leaf_name_of(&sib.rel_path), file_id, sha256, size).is_ok() {
            removed += 1;
        } else {
            preserved.push(sib.rel_path.clone());
        }
    }
    (removed, preserved)
}

/// Inspect sibling artifacts for an unsettled path without removing anything, returning any
/// unexpected siblings that hold non-operation-owned user bytes.
pub fn collect_unexpected_siblings(root: &UndoRootIdentity, op_dir: &Path, op_tag: &str, plan: &PathPlan) -> Vec<String> {
    let mut preserved = Vec::new();
    let evidence = load_evidence(op_dir, &plan.slot_id).ok().flatten();
    let target = inspect_path(root, &plan.rel_path).unwrap_or(WorkspaceInspect::Absent);
    let siblings = inspect_all_siblings(root, op_tag, plan);

    let checks: [(&SiblingInspect, bool); 4] = [
        (&siblings.install_stage, is_install_stage_expected(plan, evidence.as_ref(), &target, &siblings.install_stage.state)),
        (&siblings.install_disp, matches!(plan.initial, StoredImage::RegularFile { .. }) && image_matches_inspect(&siblings.install_disp.state, &plan.initial)),
        (&siblings.rollback_stage, is_rollback_stage_expected(plan, evidence.as_ref(), &target, &siblings.rollback_stage.state)),
        (
            &siblings.rollback_disp,
            matches!(plan.desired, StoredImage::RegularFile { .. }) && image_matches_inspect(&siblings.rollback_disp.state, &plan.desired),
        ),
    ];

    for (sib, safe_to_remove) in checks {
        if !matches!(sib.state, WorkspaceInspect::Absent) && !safe_to_remove {
            preserved.push(sib.rel_path.clone());
        }
    }
    preserved
}

// ── Windows implementation ──────────────────────────────────────────────────

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::fs::File;
    use std::io;
    use std::io::Read;
    use std::io::Write;
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::AsRawHandle;
    use std::os::windows::io::FromRawHandle;
    use std::path::Path;
    use std::path::PathBuf;
    use std::ptr::null_mut;

    use mixdog_core_api::turn_review::UndoRootIdentity;
    use mixdog_core_api::turn_review::UndoToPointError;
    use windows_sys::Win32::Foundation::ERROR_ACCESS_DENIED;
    use windows_sys::Win32::Foundation::ERROR_ALREADY_EXISTS;
    use windows_sys::Win32::Foundation::ERROR_FILE_EXISTS;
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_sys::Win32::Foundation::ERROR_LOCK_VIOLATION;
    use windows_sys::Win32::Foundation::ERROR_PATH_NOT_FOUND;
    use windows_sys::Win32::Foundation::ERROR_SHARING_VIOLATION;
    use windows_sys::Win32::Foundation::GENERIC_WRITE;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::BY_HANDLE_FILE_INFORMATION;
    use windows_sys::Win32::Storage::FileSystem::CREATE_NEW;
    use windows_sys::Win32::Storage::FileSystem::CreateDirectoryW;
    use windows_sys::Win32::Storage::FileSystem::CreateFileW;
    use windows_sys::Win32::Storage::FileSystem::DELETE;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_NORMAL;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_READONLY;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    use windows_sys::Win32::Storage::FileSystem::FILE_BASIC_INFO;
    use windows_sys::Win32::Storage::FileSystem::FILE_DISPOSITION_INFO;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
    use windows_sys::Win32::Storage::FileSystem::FILE_READ_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::FILE_READ_DATA;
    use windows_sys::Win32::Storage::FileSystem::FILE_RENAME_INFO;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_DELETE;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_WRITE;
    use windows_sys::Win32::Storage::FileSystem::FILE_WRITE_ATTRIBUTES;
    use windows_sys::Win32::Storage::FileSystem::FileBasicInfo;
    use windows_sys::Win32::Storage::FileSystem::FileDispositionInfo;
    use windows_sys::Win32::Storage::FileSystem::FileRenameInfo;
    use windows_sys::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandle;
    use windows_sys::Win32::Storage::FileSystem::GetFileInformationByHandleEx;
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
    use windows_sys::Win32::Storage::FileSystem::GetVolumeInformationByHandleW;
    use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;
    use windows_sys::Win32::Storage::FileSystem::OPEN_EXISTING;
    use windows_sys::Win32::Storage::FileSystem::SYNCHRONIZE;
    use windows_sys::Win32::Storage::FileSystem::SetFileAttributesW;
    use windows_sys::Win32::Storage::FileSystem::SetFileInformationByHandle;

    use super::*;

    fn strip_verbatim(text: String) -> String {
        if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
            format!(r"\\{rest}")
        } else if let Some(rest) = text.strip_prefix(r"\\?\") {
            rest.to_owned()
        } else {
            text
        }
    }

    fn verbatim_wide(path: &Path) -> io::Result<Vec<u16>> {
        mixdog_statefile::verbatim_wide(path)
    }

    fn handle_info(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
        // SAFETY: `file` is a valid open handle and `info` is an initialized out struct.
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(info)
    }

    fn file_id_from_info(info: &BY_HANDLE_FILE_INFORMATION) -> OsFileId {
        OsFileId { volume: u64::from(info.dwVolumeSerialNumber), index: (u128::from(info.nFileIndexHigh) << 32) | u128::from(info.nFileIndexLow) }
    }

    fn final_path(file: &File) -> io::Result<String> {
        let mut buf = vec![0u16; 32_768];
        // SAFETY: `file` is open and `buf` has length `buf.len()`.
        let len = unsafe { GetFinalPathNameByHandleW(file.as_raw_handle() as _, buf.as_mut_ptr(), buf.len() as u32, 0) } as usize;
        if len == 0 || len >= buf.len() {
            return Err(io::Error::last_os_error());
        }
        Ok(strip_verbatim(String::from_utf16_lossy(&buf[..len])))
    }

    fn open_raw(path: &Path, access: u32, share: u32, disposition: u32, flags: u32) -> io::Result<File> {
        let wide = verbatim_wide(path)?;
        // SAFETY: `wide` is NUL-terminated UTF-16; returned handle is checked against INVALID_HANDLE_VALUE.
        let handle = unsafe { CreateFileW(wide.as_ptr(), access, share, null_mut(), disposition, flags, null_mut()) };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: handle is newly opened and owned exclusively by `File`.
        Ok(unsafe { File::from_raw_handle(handle as _) })
    }

    fn open_dir_nofollow(path: &Path) -> io::Result<File> {
        open_raw(
            path,
            FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        )
    }

    fn query_drive_type(path: &str) -> Result<u32, FsCheckError> {
        let wide_path: Vec<u16> = std::ffi::OsStr::new(path).encode_wide().chain(Some(0)).collect();
        let mut mount_buf = vec![0u16; 32_768];
        // SAFETY: `wide_path` is NUL-terminated and `mount_buf` matches its length.
        let ok = unsafe { GetVolumePathNameW(wide_path.as_ptr(), mount_buf.as_mut_ptr(), mount_buf.len() as u32) };
        if ok == 0 {
            return Err(FsCheckError::UnsafeFilesystem(format!("cannot resolve volume mount point for {path}: {}", io::Error::last_os_error())));
        }
        let nul = mount_buf.iter().position(|&c| c == 0).unwrap_or(mount_buf.len());
        let mut mount = strip_verbatim(String::from_utf16_lossy(&mount_buf[..nul]));
        if !mount.ends_with('\\') {
            mount.push('\\');
        }
        let wide_mount: Vec<u16> = std::ffi::OsStr::new(&mount).encode_wide().chain(Some(0)).collect();
        // SAFETY: `wide_mount` is a NUL-terminated volume root path.
        Ok(unsafe { GetDriveTypeW(wide_mount.as_ptr()) })
    }

    fn probe_fs_safety(dir: &File, raw_root: &str) -> Result<(), FsCheckError> {
        let fp = final_path(dir).map_err(|e| FsCheckError::UnsafeFilesystem(format!("cannot resolve volume path: {e}")))?;
        // Refuse mapped network drives (`DRIVE_REMOTE`) and UNC paths by drive type before consulting
        // the reported filesystem name (SMB shares commonly report "NTFS").
        if let Ok(raw_dt) = query_drive_type(raw_root)
            && raw_dt == WIN_DRIVE_REMOTE
        {
            check_windows_volume_eligibility(&fp, raw_dt, "")?;
        }
        if fp.starts_with(r"\\") {
            check_windows_volume_eligibility(&fp, WIN_DRIVE_REMOTE, "")?;
        }
        let drive_type = query_drive_type(&fp)?;
        let mut fs_name = [0u16; 64];
        let mut flags = 0u32;
        // SAFETY: `dir` is an open handle and buffers match their lengths.
        let ok = unsafe {
            GetVolumeInformationByHandleW(
                dir.as_raw_handle() as _,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
                &mut flags,
                fs_name.as_mut_ptr(),
                fs_name.len() as u32,
            )
        };
        if ok == 0 {
            return Err(FsCheckError::UnsafeFilesystem(format!("cannot query volume capabilities for safe replacement: {}", io::Error::last_os_error())));
        }
        let nul = fs_name.iter().position(|c| *c == 0).unwrap_or(fs_name.len());
        let name = String::from_utf16_lossy(&fs_name[..nul]);
        check_windows_volume_eligibility(&fp, drive_type, &name)
    }

    /// Rename an open handle to a sibling inside `parent_dir` (`RootDirectory = NULL`,
    /// full verbatim destination path, `ReplaceIfExists = FALSE`).
    ///
    /// Win32 `SetFileInformationByHandle(FileRenameInfo)` resolves bare relative names against
    /// the process working directory rather than the file's parent directory, which fails with
    /// `ERROR_NOT_SAME_DEVICE` across volumes and moves files into CWD on the same volume.
    fn rename_handle_in_parent_noreplace(file: &File, parent_dir: &Path, new_leaf_name: &str) -> io::Result<()> {
        debug_assert!(!new_leaf_name.contains(['/', '\\']));
        let dst_path = parent_dir.join(new_leaf_name);
        let wide = verbatim_wide(&dst_path)?;
        let char_len = wide.len().saturating_sub(1);
        let name_bytes = char_len * std::mem::size_of::<u16>();
        let header_size = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
        let total_size = header_size + wide.len() * std::mem::size_of::<u16>();
        let mut buf = vec![0u8; total_size];
        // SAFETY: `buf` is at least `size_of::<FILE_RENAME_INFO>()` bytes and zero-initialized;
        // `wide` is NUL-terminated UTF-16 (`char_len` code units + trailing NUL).
        unsafe {
            let info = buf.as_mut_ptr().cast::<FILE_RENAME_INFO>();
            (*info).Anonymous.ReplaceIfExists = false;
            (*info).RootDirectory = null_mut();
            (*info).FileNameLength = name_bytes as u32;
            let dst = buf.as_mut_ptr().add(header_size).cast::<u16>();
            std::ptr::copy_nonoverlapping(wide.as_ptr(), dst, wide.len());
            let ok = SetFileInformationByHandle(file.as_raw_handle() as _, FileRenameInfo, buf.as_ptr().cast::<c_void>(), total_size as u32);
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }

    fn set_readonly_on_handle(file: &File, readonly: bool) -> io::Result<()> {
        // SAFETY: `file` is open with `FILE_WRITE_ATTRIBUTES`; `FILE_BASIC_INFO` is plain data.
        let mut basic: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
        let ok = unsafe {
            GetFileInformationByHandleEx(
                file.as_raw_handle() as _,
                FileBasicInfo,
                std::ptr::addr_of_mut!(basic).cast::<c_void>(),
                std::mem::size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let attrs = basic.FileAttributes;
        let next = if readonly { attrs | FILE_ATTRIBUTE_READONLY } else { attrs & !FILE_ATTRIBUTE_READONLY };
        if next == attrs {
            return Ok(());
        }
        let mut update: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
        update.FileAttributes = next;
        let ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle() as _,
                FileBasicInfo,
                std::ptr::addr_of!(update).cast::<c_void>(),
                std::mem::size_of::<FILE_BASIC_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn clear_readonly_path(path: &Path) {
        if let Ok(wide) = verbatim_wide(path) {
            // SAFETY: `wide` is NUL-terminated UTF-16.
            let _ = unsafe { SetFileAttributesW(wide.as_ptr(), FILE_ATTRIBUTE_NORMAL) };
        }
    }

    fn mode_from_attrs(attrs: u32) -> u32 {
        mixdog_core_api::turn_review::windows_readonly_mode(attrs & FILE_ATTRIBUTE_READONLY != 0)
    }

    fn is_readonly_mode(mode: u32) -> bool {
        mode & 0o222 == 0
    }

    fn path_eq_win(a: &str, b: &str) -> bool {
        a.trim_end_matches(['\\', '/']).eq_ignore_ascii_case(b.trim_end_matches(['\\', '/']))
    }

    pub fn capture_root_identity(root_path: &str, kind: &str) -> Result<UndoRootIdentity, FsCheckError> {
        let canon = std::fs::canonicalize(root_path).map_err(|e| FsCheckError::RootUnavailable(format!("cannot resolve root {root_path}: {e}")))?;
        let canonical_path = strip_verbatim(canon.to_string_lossy().into_owned());
        let dir =
            open_dir_nofollow(Path::new(&canonical_path)).map_err(|e| FsCheckError::RootUnavailable(format!("cannot open root {canonical_path}: {e}")))?;
        let info = handle_info(&dir).map_err(|e| FsCheckError::RootUnavailable(format!("cannot stat root {canonical_path}: {e}")))?;
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(FsCheckError::UnsafePath(format!("root {canonical_path} is a reparse point")));
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
            return Err(FsCheckError::RootUnavailable(format!("root {canonical_path} is not a directory")));
        }
        probe_fs_safety(&dir, root_path)?;
        let fid = file_id_from_info(&info);
        Ok(UndoRootIdentity { canonical_path, volume: fid.volume, file_id: fid.index, kind: kind.to_owned() })
    }

    pub fn verify_root_identity(expected: &UndoRootIdentity) -> Result<(File, String), String> {
        let dir = open_dir_nofollow(Path::new(&expected.canonical_path)).map_err(|e| format!("cannot open root {}: {e}", expected.canonical_path))?;
        let info = handle_info(&dir).map_err(|e| format!("cannot stat root {}: {e}", expected.canonical_path))?;
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(format!("root {} was replaced by a symlink/reparse point", expected.canonical_path));
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
            return Err(format!("root {} is no longer a directory", expected.canonical_path));
        }
        let fid = file_id_from_info(&info);
        if fid.volume != expected.volume || fid.index != expected.file_id {
            return Err(format!(
                "root identity mismatch for {}: expected ({}, {}), got ({}, {})",
                expected.canonical_path, expected.volume, expected.file_id, fid.volume, fid.index
            ));
        }
        let fp = final_path(&dir).map_err(|e| format!("cannot resolve root final path: {e}"))?;
        if !path_eq_win(&fp, &expected.canonical_path) {
            return Err(format!("root final path mismatch: expected {}, got {fp}", expected.canonical_path));
        }
        Ok((dir, fp))
    }

    enum WalkResult {
        Dir(PathBuf, String, Vec<String>),
        Missing,
        NotDirAncestor,
        Unsafe(String),
    }

    fn walk_parent_dir(root: &UndoRootIdentity, root_final: &str, parents: &[String], create_missing: bool) -> Result<WalkResult, FsCheckError> {
        let mut cur_path = PathBuf::from(&root.canonical_path);
        let mut expected_final = root_final.to_owned();
        let mut created_dirs = Vec::new();
        for (idx, comp) in parents.iter().enumerate() {
            cur_path.push(comp);
            expected_final.push('\\');
            expected_final.push_str(comp);
            let dir = match open_dir_nofollow(&cur_path) {
                Ok(f) => f,
                Err(e) if is_missing_err(&e) => {
                    if !create_missing {
                        return Ok(WalkResult::Missing);
                    }
                    let wide = verbatim_wide(&cur_path).map_err(|e| FsCheckError::Io(e.to_string()))?;
                    // SAFETY: `wide` is NUL-terminated UTF-16.
                    let created = unsafe { CreateDirectoryW(wide.as_ptr(), null_mut()) };
                    if created == 0 {
                        let err = io::Error::last_os_error();
                        if err.raw_os_error() != Some(ERROR_ALREADY_EXISTS as i32) {
                            return Err(FsCheckError::Io(format!("create directory {}: {err}", cur_path.display())));
                        }
                    } else {
                        created_dirs.push(parents[..=idx].join("/"));
                    }
                    if let Some(p) = cur_path.parent() {
                        let _ = sync_dir(p);
                    }
                    open_dir_nofollow(&cur_path).map_err(|e| FsCheckError::Io(format!("open created directory {}: {e}", cur_path.display())))?
                }
                Err(e) => return Err(FsCheckError::Io(format!("open directory {}: {e}", cur_path.display()))),
            };
            let info = handle_info(&dir).map_err(|e| FsCheckError::Io(e.to_string()))?;
            if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                return Ok(WalkResult::Unsafe(format!("ancestor {} is a symlink/reparse point", cur_path.display())));
            }
            if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0 {
                return Ok(WalkResult::NotDirAncestor);
            }
            if u64::from(info.dwVolumeSerialNumber) != root.volume {
                return Ok(WalkResult::Unsafe(format!("ancestor {} crosses volume boundary", cur_path.display())));
            }
            let fp = final_path(&dir).map_err(|e| FsCheckError::Io(e.to_string()))?;
            if !path_eq_win(&fp, &expected_final) {
                return Ok(WalkResult::Unsafe(format!("ancestor {} resolved outside expected path ({fp})", cur_path.display())));
            }
        }
        Ok(WalkResult::Dir(cur_path, expected_final, created_dirs))
    }

    pub fn inspect_path(root: &UndoRootIdentity, rel_path: &str) -> Result<WorkspaceInspect, FsCheckError> {
        let (_root_dir, root_final) = verify_root_identity(root).map_err(FsCheckError::RootUnavailable)?;
        let comps = split_validated_components(rel_path)?;
        let (parents, leaf) = (&comps[..comps.len() - 1], &comps[comps.len() - 1]);
        let (parent_dir, parent_final) = match walk_parent_dir(root, &root_final, parents, false)? {
            WalkResult::Dir(p, f, _) => (p, f),
            WalkResult::Missing | WalkResult::NotDirAncestor => return Ok(WorkspaceInspect::Absent),
            WalkResult::Unsafe(msg) => return Ok(WorkspaceInspect::Unsafe(msg)),
        };
        let leaf_path = parent_dir.join(leaf);
        let expected_final = format!("{parent_final}\\{leaf}");
        let mut file = match open_raw(
            &leaf_path,
            FILE_READ_DATA | FILE_READ_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
        ) {
            Ok(f) => f,
            Err(e) if is_missing_err(&e) => return Ok(WorkspaceInspect::Absent),
            Err(e)
                if matches!(
                    e.raw_os_error(),
                    Some(c) if c == ERROR_SHARING_VIOLATION as i32 || c == ERROR_LOCK_VIOLATION as i32 || c == ERROR_ACCESS_DENIED as i32
                ) =>
            {
                return Err(FsCheckError::Io(format!("{rel_path}: file is held open or inaccessible: {e}")));
            }
            Err(e) => return Ok(WorkspaceInspect::Unsafe(format!("cannot open {rel_path}: {e}"))),
        };
        let info = handle_info(&file).map_err(|e| FsCheckError::Io(e.to_string()))?;
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Ok(WorkspaceInspect::Unsafe(format!("{rel_path} is a symlink/reparse point")));
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            return Ok(WorkspaceInspect::Unsafe(format!("{rel_path} is a directory")));
        }
        if u64::from(info.dwVolumeSerialNumber) != root.volume {
            return Ok(WorkspaceInspect::Unsafe(format!("{rel_path} crosses volume boundary")));
        }
        let fp = final_path(&file).map_err(|e| FsCheckError::Io(e.to_string()))?;
        if !path_eq_win(&fp, &expected_final) {
            return Ok(WorkspaceInspect::Unsafe(format!("{rel_path} resolved outside expected path ({fp})")));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(|e| FsCheckError::Io(format!("read {rel_path}: {e}")))?;
        let sha256 = sha256_hex(&bytes);
        let size = bytes.len() as u64;
        let mode = mode_from_attrs(info.dwFileAttributes);
        let file_id = file_id_from_info(&info);
        Ok(WorkspaceInspect::RegularFile { bytes, sha256, size, mode, file_id })
    }

    pub fn remove_verified_sibling_file(
        root: &UndoRootIdentity,
        parent_rel: &str,
        leaf: &str,
        expected_file_id: OsFileId,
        expected_sha256: &str,
        expected_size: u64,
    ) -> io::Result<()> {
        let (_root_dir, root_final) = verify_root_identity(root).map_err(io::Error::other)?;
        let parents: Vec<String> =
            if parent_rel.is_empty() { Vec::new() } else { split_validated_components(parent_rel).map_err(|e| io::Error::other(format!("{e:?}")))? };
        let parent_dir = match walk_parent_dir(root, &root_final, &parents, false).map_err(|e| io::Error::other(format!("{e:?}")))? {
            WalkResult::Dir(p, _, _) => p,
            WalkResult::Missing | WalkResult::NotDirAncestor => return Ok(()),
            WalkResult::Unsafe(msg) => return Err(io::Error::other(msg)),
        };
        let path = parent_dir.join(leaf);
        let mut file =
            match open_raw(&path, DELETE | FILE_READ_DATA | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES, 0, OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT) {
                Ok(f) => f,
                Err(e) if is_missing_err(&e) => return Ok(()),
                Err(e) => return Err(e),
            };
        let info = handle_info(&file)?;
        if info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) != 0 {
            return Err(io::Error::other("sibling is not a regular file"));
        }
        if file_id_from_info(&info) != expected_file_id {
            return Err(io::Error::other("sibling identity changed before removal"));
        }
        let size = (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow);
        if size != expected_size {
            return Err(io::Error::other("sibling size changed before removal"));
        }
        let mut bytes = Vec::with_capacity(expected_size as usize);
        file.read_to_end(&mut bytes)?;
        if bytes.len() as u64 != expected_size || sha256_hex(&bytes) != expected_sha256 {
            return Err(io::Error::other("sibling bytes changed before removal"));
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_READONLY != 0 {
            let mut basic: FILE_BASIC_INFO = unsafe { std::mem::zeroed() };
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    file.as_raw_handle() as _,
                    FileBasicInfo,
                    &mut basic as *mut _ as *mut c_void,
                    std::mem::size_of::<FILE_BASIC_INFO>() as u32,
                )
            };
            if ok != 0 {
                basic.FileAttributes &= !FILE_ATTRIBUTE_READONLY;
                if basic.FileAttributes == 0 {
                    basic.FileAttributes = FILE_ATTRIBUTE_NORMAL;
                }
                unsafe {
                    SetFileInformationByHandle(
                        file.as_raw_handle() as _,
                        FileBasicInfo,
                        &basic as *const _ as *const c_void,
                        std::mem::size_of::<FILE_BASIC_INFO>() as u32,
                    );
                }
            }
        }
        let disp = FILE_DISPOSITION_INFO { DeleteFile: true };
        let ok = unsafe {
            SetFileInformationByHandle(
                file.as_raw_handle() as _,
                FileDispositionInfo,
                &disp as *const _ as *const c_void,
                std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        drop(file);
        let _ = sync_dir(&parent_dir);
        Ok(())
    }

    /// Create a unique staging file inside `parent_dir` with `CREATE_NEW`, `GENERIC_WRITE | DELETE`,
    /// `FILE_SHARE_READ`, write `bytes`, apply readonly bit if needed, `sync_all`, and return
    /// `(handle, OsFileId)`.
    fn create_stage_file(parent_dir: &Path, stage_name: &str, bytes: &[u8], mode: u32) -> Result<(File, OsFileId), UndoToPointError> {
        let stage_path = parent_dir.join(stage_name);
        // Clean up a stale stage file ONLY if it matches the expected stage blob (never delete an
        // unexpected file).
        if stage_path.exists() {
            let expected_sha = sha256_hex(bytes);
            let mut verified = false;
            if let Ok(mut existing) = open_raw(&stage_path, FILE_READ_DATA | FILE_READ_ATTRIBUTES, FILE_SHARE_READ, OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT)
                && let Ok(info) = handle_info(&existing)
                && info.dwFileAttributes & (FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_DIRECTORY) == 0
                && mode_matches(mode_from_attrs(info.dwFileAttributes), mode)
            {
                let mut existing_bytes = Vec::new();
                if existing.read_to_end(&mut existing_bytes).is_ok() && existing_bytes.len() == bytes.len() && sha256_hex(&existing_bytes) == expected_sha {
                    verified = true;
                }
            }
            if !verified {
                return Err(UndoToPointError::Conflict {
                    path: stage_name.to_owned(),
                    detail: format!("unexpected existing staging artifact at {stage_name}; refusing to overwrite or delete"),
                });
            }
            clear_readonly_path(&stage_path);
            let _ = std::fs::remove_file(&stage_path);
        }
        let mut f = open_raw(
            &stage_path,
            GENERIC_WRITE | FILE_READ_ATTRIBUTES | FILE_WRITE_ATTRIBUTES | DELETE | SYNCHRONIZE,
            FILE_SHARE_READ,
            CREATE_NEW,
            FILE_ATTRIBUTE_NORMAL,
        )
        .map_err(|e| UndoToPointError::Io { detail: format!("create stage {}: {e}", stage_path.display()) })?;
        f.write_all(bytes).map_err(|e| UndoToPointError::Io { detail: format!("write stage: {e}") })?;
        if is_readonly_mode(mode) {
            set_readonly_on_handle(&f, true).map_err(|e| UndoToPointError::Io { detail: format!("set stage readonly: {e}") })?;
        }
        f.sync_all().map_err(|e| UndoToPointError::Io { detail: format!("sync stage: {e}") })?;
        let info = handle_info(&f).map_err(|e| UndoToPointError::Io { detail: format!("stat stage: {e}") })?;
        Ok((f, file_id_from_info(&info)))
    }

    /// Open an existing regular target file exclusively against writes and deletes (`FILE_SHARE_READ`),
    /// verify it is not a reparse point or dir, verify its final path, and verify its full SHA-256.
    fn open_verified_target_exclusive(
        root: &UndoRootIdentity,
        target_path: &Path,
        expected_final: &str,
        rel_path: &str,
        expected_sha256: &str,
        expected_size: u64,
        expected_mode: u32,
    ) -> Result<(File, OsFileId), UndoToPointError> {
        let mut f =
            open_raw(target_path, FILE_READ_DATA | FILE_READ_ATTRIBUTES | DELETE | SYNCHRONIZE, FILE_SHARE_READ, OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT)
                .map_err(|e| {
                let code = e.raw_os_error();
                if code == Some(ERROR_FILE_NOT_FOUND as i32) || code == Some(ERROR_PATH_NOT_FOUND as i32) {
                    UndoToPointError::Conflict { path: rel_path.to_owned(), detail: "expected file disappeared before replacement".into() }
                } else if code == Some(ERROR_SHARING_VIOLATION as i32) || code == Some(ERROR_LOCK_VIOLATION as i32) {
                    UndoToPointError::Io { detail: format!("{rel_path}: file is held open or locked by another process") }
                } else {
                    UndoToPointError::Io { detail: format!("{rel_path}: cannot open file for replacement: {e}") }
                }
            })?;
        let info = handle_info(&f).map_err(|e| UndoToPointError::Io { detail: e.to_string() })?;
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(UndoToPointError::Conflict { path: rel_path.to_owned(), detail: "target became a symlink/reparse point".into() });
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY != 0 {
            return Err(UndoToPointError::Conflict { path: rel_path.to_owned(), detail: "target became a directory".into() });
        }
        if u64::from(info.dwVolumeSerialNumber) != root.volume {
            return Err(UndoToPointError::Conflict { path: rel_path.to_owned(), detail: "target crosses volume boundary".into() });
        }
        let fp = final_path(&f).map_err(|e| UndoToPointError::Io { detail: e.to_string() })?;
        if !path_eq_win(&fp, expected_final) {
            return Err(UndoToPointError::Conflict { path: rel_path.to_owned(), detail: format!("target resolved outside root ({fp})") });
        }
        let actual_mode = mode_from_attrs(info.dwFileAttributes);
        if !mode_matches(actual_mode, expected_mode) {
            return Err(UndoToPointError::Conflict { path: rel_path.to_owned(), detail: "file metadata changed on disk before guarded replacement".into() });
        }
        let mut bytes = Vec::new();
        f.read_to_end(&mut bytes).map_err(|e| UndoToPointError::Io { detail: format!("read target {rel_path}: {e}") })?;
        if bytes.len() as u64 != expected_size || sha256_hex(&bytes) != expected_sha256 {
            return Err(UndoToPointError::Conflict { path: rel_path.to_owned(), detail: "file changed on disk before guarded replacement".into() });
        }
        Ok((f, file_id_from_info(&info)))
    }

    fn verify_and_remove_displaced(parent_dir: &Path, disp_name: &str, expected_sha256: &str, expected_size: u64) {
        let disp_path = parent_dir.join(disp_name);
        if let Ok(mut f) = open_raw(&disp_path, FILE_READ_DATA | FILE_READ_ATTRIBUTES, FILE_SHARE_READ, OPEN_EXISTING, FILE_FLAG_OPEN_REPARSE_POINT) {
            let mut bytes = Vec::new();
            if f.read_to_end(&mut bytes).is_ok() && bytes.len() as u64 == expected_size && sha256_hex(&bytes) == expected_sha256 {
                drop(f);
                clear_readonly_path(&disp_path);
                let _ = std::fs::remove_file(&disp_path);
                let _ = sync_dir(parent_dir);
            }
        }
    }

    fn is_exists_err(e: &io::Error) -> bool {
        e.kind() == io::ErrorKind::AlreadyExists || e.raw_os_error().is_some_and(|c| c == ERROR_ALREADY_EXISTS as i32 || c == ERROR_FILE_EXISTS as i32)
    }

    pub fn install_path_guarded(
        root: &UndoRootIdentity,
        op_dir: &Path,
        op_tag: &str,
        plan: &PathPlan,
        in_flight_displaced: bool,
        hooks: &UndoTestHooks,
    ) -> Result<(), UndoToPointError> {
        let (_root_dir, root_final) =
            verify_root_identity(root).map_err(|detail| UndoToPointError::RootSubstituted { expected_path: root.canonical_path.clone(), detail })?;
        hooks.run_before_install_path(&plan.rel_path, Path::new(&root.canonical_path));

        let comps =
            split_validated_components(&plan.rel_path).map_err(|e| UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: format!("{e:?}") })?;
        let (parents, leaf) = (&comps[..comps.len() - 1], &comps[comps.len() - 1]);
        let need_parent_create = matches!(plan.desired, StoredImage::RegularFile { .. });
        let (parent_dir, parent_final, newly_created_dirs) =
            match walk_parent_dir(root, &root_final, parents, need_parent_create).map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })? {
                WalkResult::Dir(p, f, created) => (p, f, created),
                WalkResult::Missing => {
                    return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "parent directory is missing".into() });
                }
                WalkResult::NotDirAncestor => {
                    return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "ancestor path is not a directory".into() });
                }
                WalkResult::Unsafe(detail) => return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail }),
            };

        let target_path = parent_dir.join(leaf);
        let expected_final = format!("{parent_final}\\{leaf}");
        let stage_name = install_stage_name(op_tag, &plan.slot_id);
        let disp_name = install_disp_name(op_tag, &plan.slot_id);

        let mut ev = load_evidence(op_dir, &plan.slot_id)?.unwrap_or_else(|| PathEvidence {
            rel_path: plan.rel_path.clone(),
            slot_id: plan.slot_id.clone(),
            ..PathEvidence::default()
        });
        record_created_dirs(&mut ev, &newly_created_dirs);
        ev.rollback_completed = false;
        ev.rollback_staged_file_id = None;
        ev.rollback_displaced_file_id = None;

        match (&plan.initial, &plan.desired) {
            (StoredImage::Absent, StoredImage::RegularFile { .. }) => {
                let (bytes, mode) = read_verified_blob(op_dir, &plan.desired)?.expect("desired regular file");
                let (stage_handle, stage_fid) = create_stage_file(&parent_dir, &stage_name, &bytes, mode)?;
                ev.install_staged_file_id = Some(stage_fid);
                save_evidence(op_dir, &ev)?;
                hooks.run_before_install_place(&plan.rel_path, Path::new(&root.canonical_path));
                if let Err(e) = rename_handle_in_parent_noreplace(&stage_handle, &parent_dir, leaf) {
                    drop(stage_handle);
                    let stage_path = parent_dir.join(&stage_name);
                    clear_readonly_path(&stage_path);
                    let _ = std::fs::remove_file(&stage_path);
                    ev.install_staged_file_id = None;
                    let _ = save_evidence(op_dir, &ev);
                    return Err(if is_exists_err(&e) {
                        UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "destination already exists; refusing to overwrite".into() }
                    } else {
                        UndoToPointError::Io { detail: format!("place {}: {e}", plan.rel_path) }
                    });
                }
                drop(stage_handle);
                let _ = sync_dir(&parent_dir);
                hooks.trigger_first_fs_effect()?;
                ev.install_completed = true;
                save_evidence(op_dir, &ev)?;
            }
            (StoredImage::RegularFile { sha256: init_sha, size: init_size, mode: init_mode, .. }, StoredImage::Absent) => {
                let (target_handle, target_fid) =
                    open_verified_target_exclusive(root, &target_path, &expected_final, &plan.rel_path, init_sha, *init_size, *init_mode)?;
                if let Err(e) = rename_handle_in_parent_noreplace(&target_handle, &parent_dir, &disp_name) {
                    return Err(UndoToPointError::Io { detail: format!("displace {}: {e}", plan.rel_path) });
                }
                drop(target_handle);
                let _ = sync_dir(&parent_dir);
                hooks.trigger_first_fs_effect()?;
                ev.install_displaced_file_id = Some(target_fid);
                ev.install_completed = true;
                save_evidence(op_dir, &ev)?;
                verify_and_remove_displaced(&parent_dir, &disp_name, init_sha, *init_size);
                prune_empty_ancestors(root, &plan.removable_ancestors);
            }
            (StoredImage::RegularFile { sha256: init_sha, size: init_size, mode: init_mode, .. }, StoredImage::RegularFile { .. }) => {
                let (bytes, mode) = read_verified_blob(op_dir, &plan.desired)?.expect("desired regular file");
                let (stage_handle, stage_fid) = create_stage_file(&parent_dir, &stage_name, &bytes, mode)?;
                ev.install_staged_file_id = Some(stage_fid);
                save_evidence(op_dir, &ev)?;

                let displaced_fid = if in_flight_displaced {
                    // Already displaced before an earlier crash; verify displacement file still matches initial.
                    let disp_path = parent_dir.join(&disp_name);
                    let disp_final = format!("{parent_final}\\{disp_name}");
                    let (_h, fid) = open_verified_target_exclusive(root, &disp_path, &disp_final, &plan.rel_path, init_sha, *init_size, *init_mode)?;
                    fid
                } else {
                    let (target_handle, target_fid) =
                        match open_verified_target_exclusive(root, &target_path, &expected_final, &plan.rel_path, init_sha, *init_size, *init_mode) {
                            Ok(pair) => pair,
                            Err(err) => {
                                drop(stage_handle);
                                let stage_path = parent_dir.join(&stage_name);
                                clear_readonly_path(&stage_path);
                                let _ = std::fs::remove_file(&stage_path);
                                ev.install_staged_file_id = None;
                                let _ = save_evidence(op_dir, &ev);
                                return Err(err);
                            }
                        };
                    if let Err(e) = rename_handle_in_parent_noreplace(&target_handle, &parent_dir, &disp_name) {
                        drop(stage_handle);
                        let stage_path = parent_dir.join(&stage_name);
                        clear_readonly_path(&stage_path);
                        let _ = std::fs::remove_file(&stage_path);
                        ev.install_staged_file_id = None;
                        let _ = save_evidence(op_dir, &ev);
                        return Err(UndoToPointError::Io { detail: format!("displace {}: {e}", plan.rel_path) });
                    }
                    drop(target_handle);
                    let _ = sync_dir(&parent_dir);
                    hooks.trigger_first_fs_effect()?;
                    target_fid
                };

                hooks.run_before_install_place(&plan.rel_path, Path::new(&root.canonical_path));
                if let Err(e) = rename_handle_in_parent_noreplace(&stage_handle, &parent_dir, leaf) {
                    drop(stage_handle);
                    let stage_path = parent_dir.join(&stage_name);
                    clear_readonly_path(&stage_path);
                    let _ = std::fs::remove_file(&stage_path);
                    // Keep `disp_name` intact so neither user's new arrival nor initial bytes are lost.
                    return Err(if is_exists_err(&e) {
                        UndoToPointError::Conflict {
                            path: plan.rel_path.clone(),
                            detail: "a new file arrived during replacement; refusing to overwrite".into(),
                        }
                    } else {
                        UndoToPointError::Io { detail: format!("place {}: {e}", plan.rel_path) }
                    });
                }
                drop(stage_handle);
                let _ = sync_dir(&parent_dir);
                ev.install_displaced_file_id = Some(displaced_fid);
                ev.install_completed = true;
                save_evidence(op_dir, &ev)?;
                verify_and_remove_displaced(&parent_dir, &disp_name, init_sha, *init_size);
            }
            (StoredImage::Absent, StoredImage::Absent) => {}
        }

        hooks.trigger_after_path_installed(&plan.rel_path)?;
        Ok(())
    }

    pub fn finish_installed_cleanup(root: &UndoRootIdentity, op_dir: &Path, op_tag: &str, plan: &PathPlan) -> Result<(), UndoToPointError> {
        let mut ev = load_evidence(op_dir, &plan.slot_id)?.unwrap_or_else(|| PathEvidence {
            rel_path: plan.rel_path.clone(),
            slot_id: plan.slot_id.clone(),
            ..PathEvidence::default()
        });
        if !ev.install_completed {
            ev.install_completed = true;
            save_evidence(op_dir, &ev)?;
        }
        let parent_rel = parent_rel_of(&plan.rel_path);
        let (_root_dir, root_final) =
            verify_root_identity(root).map_err(|detail| UndoToPointError::RootSubstituted { expected_path: root.canonical_path.clone(), detail })?;
        let parents: Vec<String> = if parent_rel.is_empty() {
            Vec::new()
        } else {
            split_validated_components(parent_rel).map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })?
        };
        if let WalkResult::Dir(parent_dir, _, _) =
            walk_parent_dir(root, &root_final, &parents, false).map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })?
        {
            if let StoredImage::RegularFile { sha256, size, .. } = &plan.initial {
                verify_and_remove_displaced(&parent_dir, &install_disp_name(op_tag, &plan.slot_id), sha256, *size);
            }
            if let StoredImage::RegularFile { sha256, size, .. } = &plan.desired {
                verify_and_remove_displaced(&parent_dir, &install_stage_name(op_tag, &plan.slot_id), sha256, *size);
            }
        }
        Ok(())
    }

    pub fn rollback_path_guarded(
        root: &UndoRootIdentity,
        op_dir: &Path,
        op_tag: &str,
        plan: &PathPlan,
        class: &UndoPathClass,
        hooks: &UndoTestHooks,
    ) -> Result<(), UndoToPointError> {
        let (_root_dir, root_final) =
            verify_root_identity(root).map_err(|detail| UndoToPointError::RootSubstituted { expected_path: root.canonical_path.clone(), detail })?;
        let comps =
            split_validated_components(&plan.rel_path).map_err(|e| UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: format!("{e:?}") })?;
        let (parents, leaf) = (&comps[..comps.len() - 1], &comps[comps.len() - 1]);
        let need_parent_create = matches!(plan.initial, StoredImage::RegularFile { .. });
        let (parent_dir, parent_final) =
            match walk_parent_dir(root, &root_final, parents, need_parent_create).map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })? {
                WalkResult::Dir(p, f, _) => (p, f),
                WalkResult::Missing => {
                    return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "parent directory is missing".into() });
                }
                WalkResult::NotDirAncestor => {
                    return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "ancestor path is not a directory".into() });
                }
                WalkResult::Unsafe(detail) => return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail }),
            };

        let target_path = parent_dir.join(leaf);
        let expected_final = format!("{parent_final}\\{leaf}");
        let rb_stage_name = rollback_stage_name(op_tag, &plan.slot_id);
        let rb_disp_name = rollback_disp_name(op_tag, &plan.slot_id);
        let inst_disp_name = install_disp_name(op_tag, &plan.slot_id);
        let inst_stage_name = install_stage_name(op_tag, &plan.slot_id);

        let mut ev = load_evidence(op_dir, &plan.slot_id)?.unwrap_or_else(|| PathEvidence {
            rel_path: plan.rel_path.clone(),
            slot_id: plan.slot_id.clone(),
            ..PathEvidence::default()
        });

        // Case A: crashed right after install displaced Initial -> inst_disp (before Desired was placed).
        if matches!(class, UndoPathClass::InFlightInstallDisplaced) {
            let StoredImage::RegularFile { sha256: init_sha, size: init_size, mode: init_mode, .. } = &plan.initial else {
                return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "invalid in-flight state".into() });
            };
            let disp_path = parent_dir.join(&inst_disp_name);
            let disp_final = format!("{parent_final}\\{inst_disp_name}");
            let (disp_handle, disp_fid) = open_verified_target_exclusive(root, &disp_path, &disp_final, &plan.rel_path, init_sha, *init_size, *init_mode)?;
            if let Err(e) = rename_handle_in_parent_noreplace(&disp_handle, &parent_dir, leaf) {
                return Err(if is_exists_err(&e) {
                    UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "new file arrived at path; refusing to overwrite on rollback".into() }
                } else {
                    UndoToPointError::Io { detail: format!("restore displaced {}: {e}", plan.rel_path) }
                });
            }
            drop(disp_handle);
            let inst_stage_path = parent_dir.join(&inst_stage_name);
            clear_readonly_path(&inst_stage_path);
            let _ = std::fs::remove_file(&inst_stage_path);
            let _ = sync_dir(&parent_dir);
            hooks.trigger_first_rollback_fs_effect()?;
            ev.install_staged_file_id = None;
            ev.install_completed = false;
            ev.rollback_staged_file_id = Some(disp_fid);
            ev.rollback_completed = true;
            save_evidence(op_dir, &ev)?;
            hooks.trigger_after_rollback_path(&plan.rel_path)?;
            return Ok(());
        }

        // Case B: restoring from Desired (or InFlightRollbackDisplaced) back to Initial.
        match (&plan.desired, &plan.initial) {
            (StoredImage::RegularFile { sha256: des_sha, size: des_size, mode: des_mode, .. }, StoredImage::Absent) => {
                let target_fid = if matches!(class, UndoPathClass::InFlightRollbackDisplaced) {
                    let rb_disp_path = parent_dir.join(&rb_disp_name);
                    let rb_disp_final = format!("{parent_final}\\{rb_disp_name}");
                    let (_h, fid) = open_verified_target_exclusive(root, &rb_disp_path, &rb_disp_final, &plan.rel_path, des_sha, *des_size, *des_mode)?;
                    fid
                } else {
                    let (target_handle, target_fid) =
                        open_verified_target_exclusive(root, &target_path, &expected_final, &plan.rel_path, des_sha, *des_size, *des_mode)?;
                    if let Err(e) = rename_handle_in_parent_noreplace(&target_handle, &parent_dir, &rb_disp_name) {
                        return Err(UndoToPointError::Io { detail: format!("rollback displace {}: {e}", plan.rel_path) });
                    }
                    drop(target_handle);
                    let _ = sync_dir(&parent_dir);
                    hooks.trigger_first_rollback_fs_effect()?;
                    target_fid
                };
                ev.install_staged_file_id = None;
                ev.install_completed = false;
                ev.rollback_displaced_file_id = Some(target_fid);
                ev.rollback_completed = true;
                save_evidence(op_dir, &ev)?;
                verify_and_remove_displaced(&parent_dir, &rb_disp_name, des_sha, *des_size);
                prune_empty_ancestors(root, &ev.install_created_dirs);
            }
            (StoredImage::Absent, StoredImage::RegularFile { .. }) => {
                let (bytes, mode) = read_verified_blob(op_dir, &plan.initial)?.expect("initial regular file");
                let (stage_handle, stage_fid) = create_stage_file(&parent_dir, &rb_stage_name, &bytes, mode)?;
                ev.rollback_staged_file_id = Some(stage_fid);
                save_evidence(op_dir, &ev)?;
                if let Err(e) = rename_handle_in_parent_noreplace(&stage_handle, &parent_dir, leaf) {
                    drop(stage_handle);
                    let stage_path = parent_dir.join(&rb_stage_name);
                    clear_readonly_path(&stage_path);
                    let _ = std::fs::remove_file(&stage_path);
                    return Err(if is_exists_err(&e) {
                        UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "new file arrived at path; refusing to overwrite on rollback".into() }
                    } else {
                        UndoToPointError::Io { detail: format!("rollback restore {}: {e}", plan.rel_path) }
                    });
                }
                drop(stage_handle);
                let _ = sync_dir(&parent_dir);
                hooks.trigger_first_rollback_fs_effect()?;
                ev.install_staged_file_id = None;
                ev.install_completed = false;
                ev.rollback_completed = true;
                save_evidence(op_dir, &ev)?;
                if let StoredImage::RegularFile { sha256, size, .. } = &plan.initial {
                    verify_and_remove_displaced(&parent_dir, &inst_disp_name, sha256, *size);
                }
            }
            (StoredImage::RegularFile { sha256: des_sha, size: des_size, mode: des_mode, .. }, StoredImage::RegularFile { .. }) => {
                let (bytes, mode) = read_verified_blob(op_dir, &plan.initial)?.expect("initial regular file");
                let (stage_handle, stage_fid) = create_stage_file(&parent_dir, &rb_stage_name, &bytes, mode)?;
                ev.rollback_staged_file_id = Some(stage_fid);
                save_evidence(op_dir, &ev)?;

                let rb_displaced_fid = if matches!(class, UndoPathClass::InFlightRollbackDisplaced) {
                    let rb_disp_path = parent_dir.join(&rb_disp_name);
                    let rb_disp_final = format!("{parent_final}\\{rb_disp_name}");
                    let (_h, fid) = open_verified_target_exclusive(root, &rb_disp_path, &rb_disp_final, &plan.rel_path, des_sha, *des_size, *des_mode)?;
                    fid
                } else {
                    let (target_handle, target_fid) =
                        open_verified_target_exclusive(root, &target_path, &expected_final, &plan.rel_path, des_sha, *des_size, *des_mode)?;
                    if let Err(e) = rename_handle_in_parent_noreplace(&target_handle, &parent_dir, &rb_disp_name) {
                        drop(stage_handle);
                        let stage_path = parent_dir.join(&rb_stage_name);
                        clear_readonly_path(&stage_path);
                        let _ = std::fs::remove_file(&stage_path);
                        return Err(UndoToPointError::Io { detail: format!("rollback displace {}: {e}", plan.rel_path) });
                    }
                    drop(target_handle);
                    let _ = sync_dir(&parent_dir);
                    hooks.trigger_first_rollback_fs_effect()?;
                    target_fid
                };

                if let Err(e) = rename_handle_in_parent_noreplace(&stage_handle, &parent_dir, leaf) {
                    drop(stage_handle);
                    let stage_path = parent_dir.join(&rb_stage_name);
                    clear_readonly_path(&stage_path);
                    let _ = std::fs::remove_file(&stage_path);
                    return Err(if is_exists_err(&e) {
                        UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "new file arrived during rollback; refusing to overwrite".into() }
                    } else {
                        UndoToPointError::Io { detail: format!("rollback place {}: {e}", plan.rel_path) }
                    });
                }
                drop(stage_handle);
                let _ = sync_dir(&parent_dir);
                ev.install_staged_file_id = None;
                ev.install_completed = false;
                ev.rollback_displaced_file_id = Some(rb_displaced_fid);
                ev.rollback_completed = true;
                save_evidence(op_dir, &ev)?;
                verify_and_remove_displaced(&parent_dir, &rb_disp_name, des_sha, *des_size);
                if let StoredImage::RegularFile { sha256, size, .. } = &plan.initial {
                    verify_and_remove_displaced(&parent_dir, &inst_disp_name, sha256, *size);
                }
            }
            (StoredImage::Absent, StoredImage::Absent) => {}
        }

        hooks.trigger_after_rollback_path(&plan.rel_path)?;
        Ok(())
    }

    fn prune_empty_ancestors(root: &UndoRootIdentity, allowed_dirs: &[String]) {
        for rel_dir in sorted_deepest_first(allowed_dirs) {
            let Ok((_root_dir, root_final)) = verify_root_identity(root) else { break };
            let Ok(comps) = split_validated_components(&rel_dir) else { continue };
            let (parents, leaf) = (&comps[..comps.len() - 1], &comps[comps.len() - 1]);
            let Ok(WalkResult::Dir(parent_dir, parent_final, _)) = walk_parent_dir(root, &root_final, parents, false) else { continue };
            let dir_path = parent_dir.join(leaf);
            let expected_final = format!("{parent_final}\\{leaf}");
            let Ok(handle) = open_dir_nofollow(&dir_path) else { continue };
            let Ok(info) = handle_info(&handle) else { continue };
            if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
                || info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
                || u64::from(info.dwVolumeSerialNumber) != root.volume
            {
                continue;
            }
            if final_path(&handle).ok().is_none_or(|fp| !path_eq_win(&fp, &expected_final)) {
                continue;
            }
            drop(handle);
            if std::fs::remove_dir(&dir_path).is_ok() {
                let _ = sync_dir(&parent_dir);
            }
        }
    }
}

// ── Unix (Linux & macOS) implementation ─────────────────────────────────────

#[cfg(unix)]
mod platform {
    use std::ffi::CString;
    use std::fs::File;
    use std::io;
    use std::io::Read;
    use std::io::Write;
    use std::os::fd::AsRawFd;
    use std::os::fd::FromRawFd;
    use std::os::fd::OwnedFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    use mixdog_core_api::turn_review::UndoRootIdentity;
    use mixdog_core_api::turn_review::UndoToPointError;

    use super::*;

    fn cstr(name: &str) -> io::Result<CString> {
        CString::new(name.as_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL byte in filename"))
    }

    fn cpath(path: &Path) -> io::Result<CString> {
        CString::new(path.as_os_str().as_bytes()).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "NUL byte in path"))
    }

    fn fstat_fd(fd: libc::c_int) -> io::Result<libc::stat> {
        // SAFETY: zeroed `libc::stat` is initialized by `fstat`.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(fd, &mut st) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(st)
    }

    fn open_dir_nofollow(path: &Path) -> io::Result<OwnedFd> {
        let c = cpath(path)?;
        // SAFETY: `c` is NUL-terminated.
        let fd = unsafe { libc::open(c.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
        if fd < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `fd` is a newly opened valid descriptor.
        Ok(unsafe { OwnedFd::from_raw_fd(fd) })
    }

    fn fsync_fd(fd: libc::c_int) -> io::Result<()> {
        // SAFETY: `fd` is open.
        if unsafe { libc::fsync(fd) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn probe_fs_safety(dir_fd: libc::c_int) -> Result<(), FsCheckError> {
        #[cfg(target_os = "linux")]
        {
            let mut st: libc::statfs = unsafe { std::mem::zeroed() };
            if unsafe { libc::fstatfs(dir_fd, &mut st) } != 0 {
                return Err(FsCheckError::UnsafeFilesystem(format!("fstatfs failed: {}", io::Error::last_os_error())));
            }
            check_linux_fs_magic(st.f_type as u64)
        }
        #[cfg(target_os = "macos")]
        {
            let mut st: libc::statfs = unsafe { std::mem::zeroed() };
            if unsafe { libc::fstatfs(dir_fd, &mut st) } != 0 {
                return Err(FsCheckError::UnsafeFilesystem(format!("fstatfs failed: {}", io::Error::last_os_error())));
            }
            let raw: Vec<u8> = st.f_fstypename.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
            let name = String::from_utf8_lossy(&raw);
            check_macos_fs_eligibility(st.f_flags, name.as_ref())
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = dir_fd;
            Err(FsCheckError::UnsafeFilesystem("unsupported unix platform for filesystem safety verification; refusing file mode".into()))
        }
    }

    /// Atomically rename `from` -> `to` inside `parent_fd`, refusing if `to` already exists.
    /// Never falls back to `linkat` + `unlinkat` by name (which could delete a concurrent atomic
    /// save that replaced `from` between `linkat` and `unlinkat`).
    fn renameat_noreplace(parent_fd: libc::c_int, from: &str, to: &str) -> Result<(), io::Error> {
        let c_from = cstr(from)?;
        let c_to = cstr(to)?;
        #[cfg(target_os = "linux")]
        {
            const RENAME_NOREPLACE: libc::c_uint = 1;
            let rc = unsafe { libc::syscall(libc::SYS_renameat2, parent_fd, c_from.as_ptr(), parent_fd, c_to.as_ptr(), RENAME_NOREPLACE) };
            if rc == 0 {
                return Ok(());
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error().is_some_and(|c| c == libc::ENOSYS || c == libc::EINVAL || c == libc::EOPNOTSUPP) {
                return Err(io::Error::new(io::ErrorKind::Unsupported, format!("renameat2(RENAME_NOREPLACE) unsupported: {err}")));
            }
            Err(err)
        }
        #[cfg(target_os = "macos")]
        {
            const RENAME_EXCL: libc::c_uint = 0x0000_0004;
            let rc = unsafe { libc::renameatx_np(parent_fd, c_from.as_ptr(), parent_fd, c_to.as_ptr(), RENAME_EXCL) };
            if rc == 0 {
                return Ok(());
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error().is_some_and(|c| c == libc::ENOTSUP || c == libc::EINVAL) {
                return Err(io::Error::new(io::ErrorKind::Unsupported, format!("renameatx_np(RENAME_EXCL) unsupported: {err}")));
            }
            Err(err)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = (parent_fd, c_from, c_to);
            Err(io::Error::new(io::ErrorKind::Unsupported, "atomic no-replace rename is unsupported on this platform"))
        }
    }

    /// Atomically swap `a` and `b` inside `parent_fd` (Linux `RENAME_EXCHANGE`, macOS `RENAME_SWAP`).
    fn renameat_exchange(parent_fd: libc::c_int, a: &str, b: &str) -> Result<SwapOutcome, io::Error> {
        let c_a = cstr(a)?;
        let c_b = cstr(b)?;
        #[cfg(target_os = "linux")]
        {
            const RENAME_EXCHANGE: libc::c_uint = 2;
            let rc = unsafe { libc::syscall(libc::SYS_renameat2, parent_fd, c_a.as_ptr(), parent_fd, c_b.as_ptr(), RENAME_EXCHANGE) };
            if rc == 0 {
                return Ok(SwapOutcome::Swapped);
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error().is_some_and(|c| c == libc::ENOSYS || c == libc::EINVAL || c == libc::EOPNOTSUPP) {
                return Ok(SwapOutcome::Unsupported);
            }
            Err(err)
        }
        #[cfg(target_os = "macos")]
        {
            const RENAME_SWAP: libc::c_uint = 0x0000_0002;
            let rc = unsafe { libc::renameatx_np(parent_fd, c_a.as_ptr(), parent_fd, c_b.as_ptr(), RENAME_SWAP) };
            if rc == 0 {
                return Ok(SwapOutcome::Swapped);
            }
            let err = io::Error::last_os_error();
            if err.raw_os_error().is_some_and(|c| c == libc::ENOTSUP || c == libc::EINVAL) {
                return Ok(SwapOutcome::Unsupported);
            }
            Err(err)
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = (c_a, c_b);
            Ok(SwapOutcome::Unsupported)
        }
    }

    fn unlinkat_checked(parent_fd: libc::c_int, name: &str) -> io::Result<()> {
        let c = cstr(name)?;
        if unsafe { libc::unlinkat(parent_fd, c.as_ptr(), 0) } != 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::ENOENT) {
                return Err(err);
            }
        }
        Ok(())
    }

    fn unlinkat_quiet(parent_fd: libc::c_int, name: &str) {
        let _ = unlinkat_checked(parent_fd, name);
    }

    fn rel_in_parent(parent_rel: &str, name: &str) -> String {
        if parent_rel.is_empty() { name.to_owned() } else { format!("{parent_rel}/{name}") }
    }

    /// Derive a reboot-stable volume identifier for `fd` (macOS `ATTR_VOL_UUID`, Linux
    /// `FS_IOC_GETFSUUID` or `fstatfs.f_fsid`), falling back to `fallback_dev` only when the OS
    /// reports no persistent filesystem UUID/fsid.
    fn stable_volume_id(fd: libc::c_int, fallback_dev: u64) -> u64 {
        #[cfg(target_os = "macos")]
        {
            #[repr(C)]
            struct VolUuidBuf {
                length: u32,
                uuid: [u8; 16],
            }
            const ATTR_BIT_MAP_COUNT: u16 = 5;
            const ATTR_VOL_INFO: u32 = 0x8000_0000;
            const ATTR_VOL_UUID: u32 = 0x0004_0000;
            let mut al: libc::attrlist = unsafe { std::mem::zeroed() };
            al.bitmapcount = ATTR_BIT_MAP_COUNT;
            al.volattr = ATTR_VOL_INFO | ATTR_VOL_UUID;
            let mut buf: VolUuidBuf = unsafe { std::mem::zeroed() };
            let rc = unsafe {
                libc::fgetattrlist(
                    fd,
                    (&mut al as *mut libc::attrlist).cast::<libc::c_void>(),
                    (&mut buf as *mut VolUuidBuf).cast::<libc::c_void>(),
                    std::mem::size_of::<VolUuidBuf>(),
                    0,
                )
            };
            if rc == 0 && (buf.length as usize) >= std::mem::size_of::<VolUuidBuf>() && buf.uuid != [0u8; 16] {
                return fold_volume_uuid(&buf.uuid);
            }
            let mut st: libc::statfs = unsafe { std::mem::zeroed() };
            if unsafe { libc::fstatfs(fd, &mut st) } == 0 {
                let bytes = unsafe { std::slice::from_raw_parts((&st.f_fsid as *const libc::fsid_t).cast::<u8>(), std::mem::size_of::<libc::fsid_t>()) };
                if bytes.iter().any(|&b| b != 0) {
                    return fold_volume_uuid(bytes);
                }
            }
            fallback_dev
        }
        #[cfg(target_os = "linux")]
        {
            #[repr(C)]
            struct FsUuid2 {
                len: u8,
                uuid: [u8; 16],
            }
            // Linux UAPI: `_IOR(0x15, 0, struct fsuuid2)`
            const FS_IOC_GETFSUUID: u64 = (2u64 << 30) | ((std::mem::size_of::<FsUuid2>() as u64) << 16) | (0x15u64 << 8);
            let mut out: FsUuid2 = unsafe { std::mem::zeroed() };
            if unsafe { libc::ioctl(fd, FS_IOC_GETFSUUID as libc::Ioctl, &mut out) } == 0 && out.len > 0 && (out.len as usize) <= out.uuid.len() {
                return fold_volume_uuid(&out.uuid[..out.len as usize]);
            }
            let mut st: libc::statfs = unsafe { std::mem::zeroed() };
            if unsafe { libc::fstatfs(fd, &mut st) } == 0 {
                let bytes = unsafe { std::slice::from_raw_parts((&st.f_fsid as *const libc::fsid_t).cast::<u8>(), std::mem::size_of::<libc::fsid_t>()) };
                if bytes.iter().any(|&b| b != 0) {
                    return fold_volume_uuid(bytes);
                }
            }
            fallback_dev
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            let _ = fd;
            fallback_dev
        }
    }

    struct UnixDirOps {
        parent_fd: libc::c_int,
        live_dev: u64,
        stable_volume: u64,
    }

    impl DirReplaceOps for UnixDirOps {
        fn inspect(&mut self, name: &str, label: &str) -> Result<WorkspaceInspect, FsCheckError> {
            inspect_in_dir(self.parent_fd, self.live_dev, self.stable_volume, name, label)
        }

        fn rename_exchange(&mut self, a: &str, b: &str) -> Result<SwapOutcome, io::Error> {
            renameat_exchange(self.parent_fd, a, b)
        }

        fn rename_noreplace(&mut self, from: &str, to: &str) -> Result<(), io::Error> {
            renameat_noreplace(self.parent_fd, from, to)
        }

        fn unlink(&mut self, name: &str) -> io::Result<()> {
            unlinkat_checked(self.parent_fd, name)
        }

        fn fsync_dir(&mut self) -> io::Result<()> {
            fsync_fd(self.parent_fd)
        }
    }

    pub fn capture_root_identity(root_path: &str, kind: &str) -> Result<UndoRootIdentity, FsCheckError> {
        let canon = std::fs::canonicalize(root_path).map_err(|e| FsCheckError::RootUnavailable(format!("cannot resolve root {root_path}: {e}")))?;
        let canonical_path = canon.to_string_lossy().into_owned();
        let fd = open_dir_nofollow(&canon).map_err(|e| FsCheckError::RootUnavailable(format!("cannot open root {canonical_path}: {e}")))?;
        let st = fstat_fd(fd.as_raw_fd()).map_err(|e| FsCheckError::RootUnavailable(e.to_string()))?;
        if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
            return Err(FsCheckError::RootUnavailable(format!("root {canonical_path} is not a directory")));
        }
        probe_fs_safety(fd.as_raw_fd())?;
        let volume = stable_volume_id(fd.as_raw_fd(), st.st_dev as u64);
        Ok(UndoRootIdentity { canonical_path, volume, file_id: u128::from(st.st_ino), kind: kind.to_owned() })
    }

    pub fn verify_root_identity(expected: &UndoRootIdentity) -> Result<(OwnedFd, u64), String> {
        let fd = open_dir_nofollow(Path::new(&expected.canonical_path)).map_err(|e| format!("cannot open root {}: {e}", expected.canonical_path))?;
        let st = fstat_fd(fd.as_raw_fd()).map_err(|e| format!("cannot stat root {}: {e}", expected.canonical_path))?;
        if (st.st_mode & libc::S_IFMT) != libc::S_IFDIR {
            return Err(format!("root {} is no longer a directory", expected.canonical_path));
        }
        let live_dev = st.st_dev as u64;
        let actual_volume = stable_volume_id(fd.as_raw_fd(), live_dev);
        if actual_volume != expected.volume || u128::from(st.st_ino) != expected.file_id {
            return Err(format!(
                "root identity mismatch for {}: expected ({}, {}), got ({}, {})",
                expected.canonical_path, expected.volume, expected.file_id, actual_volume, st.st_ino
            ));
        }
        Ok((fd, live_dev))
    }

    enum WalkResult {
        Dir(OwnedFd, Vec<String>),
        Missing,
        NotDirAncestor,
        Unsafe(String),
    }

    fn walk_parent_dir(root_fd: OwnedFd, live_dev: u64, parents: &[String], create_missing: bool) -> Result<WalkResult, FsCheckError> {
        let mut cur = root_fd;
        let mut created_dirs = Vec::new();
        for (idx, comp) in parents.iter().enumerate() {
            let c = cstr(comp).map_err(|e| FsCheckError::UnsafePath(e.to_string()))?;
            let next = unsafe { libc::openat(cur.as_raw_fd(), c.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
            let next_fd = if next >= 0 {
                unsafe { OwnedFd::from_raw_fd(next) }
            } else {
                let err = io::Error::last_os_error();
                let code = err.raw_os_error();
                if code == Some(libc::ELOOP) {
                    return Ok(WalkResult::Unsafe(format!("ancestor component '{comp}' is a symlink")));
                }
                if code == Some(libc::ENOTDIR) {
                    return Ok(WalkResult::NotDirAncestor);
                }
                if code == Some(libc::ENOENT) {
                    if !create_missing {
                        return Ok(WalkResult::Missing);
                    }
                    if unsafe { libc::mkdirat(cur.as_raw_fd(), c.as_ptr(), 0o755) } != 0 {
                        let mk_err = io::Error::last_os_error();
                        if mk_err.raw_os_error() != Some(libc::EEXIST) {
                            return Err(FsCheckError::Io(format!("mkdirat '{comp}': {mk_err}")));
                        }
                    } else {
                        created_dirs.push(parents[..=idx].join("/"));
                    }
                    fsync_fd(cur.as_raw_fd()).map_err(|e| FsCheckError::Io(format!("fsync parent after mkdirat '{comp}': {e}")))?;
                    let retry = unsafe { libc::openat(cur.as_raw_fd(), c.as_ptr(), libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC) };
                    if retry < 0 {
                        let retry_err = io::Error::last_os_error();
                        if retry_err.raw_os_error() == Some(libc::ELOOP) {
                            return Ok(WalkResult::Unsafe(format!("cannot safely open created directory '{comp}': {retry_err}")));
                        }
                        return Err(FsCheckError::Io(format!("cannot open created directory '{comp}': {retry_err}")));
                    }
                    unsafe { OwnedFd::from_raw_fd(retry) }
                } else {
                    return Err(FsCheckError::Io(format!("openat '{comp}': {err}")));
                }
            };
            let st = fstat_fd(next_fd.as_raw_fd()).map_err(|e| FsCheckError::Io(e.to_string()))?;
            if st.st_dev as u64 != live_dev {
                return Ok(WalkResult::Unsafe(format!("ancestor component '{comp}' crosses filesystem boundary")));
            }
            cur = next_fd;
        }
        Ok(WalkResult::Dir(cur, created_dirs))
    }

    fn inspect_in_dir(parent_fd: libc::c_int, live_dev: u64, stable_volume: u64, name: &str, label: &str) -> Result<WorkspaceInspect, FsCheckError> {
        let c = cstr(name).map_err(|e| FsCheckError::UnsafePath(e.to_string()))?;
        // Stat without opening first so a FIFO/device node never blocks preview or recovery.
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstatat(parent_fd, c.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ENOENT) {
                return Ok(WorkspaceInspect::Absent);
            }
            return Err(FsCheckError::Io(format!("cannot stat {label}: {err}")));
        }
        match st.st_mode & libc::S_IFMT {
            libc::S_IFLNK => return Ok(WorkspaceInspect::Unsafe(format!("{label} is a symlink"))),
            libc::S_IFREG => {}
            _ => return Ok(WorkspaceInspect::Unsafe(format!("{label} is not a regular file"))),
        }
        if st.st_dev as u64 != live_dev {
            return Ok(WorkspaceInspect::Unsafe(format!("{label} crosses filesystem boundary")));
        }
        // Open with O_NONBLOCK as a second line of defense in case a FIFO raced between fstatat and openat.
        let raw = unsafe { libc::openat(parent_fd, c.as_ptr(), libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK) };
        if raw < 0 {
            let err = io::Error::last_os_error();
            let code = err.raw_os_error();
            if code == Some(libc::ENOENT) {
                return Ok(WorkspaceInspect::Absent);
            }
            if code == Some(libc::ELOOP) {
                return Ok(WorkspaceInspect::Unsafe(format!("{label} is a symlink")));
            }
            return Err(FsCheckError::Io(format!("cannot open {label}: {err}")));
        }
        let mut file = unsafe { File::from_raw_fd(raw) };
        let meta = file.metadata().map_err(|e| FsCheckError::Io(e.to_string()))?;
        if !meta.file_type().is_file() {
            return Ok(WorkspaceInspect::Unsafe(format!("{label} is not a regular file")));
        }
        if meta.dev() != live_dev {
            return Ok(WorkspaceInspect::Unsafe(format!("{label} crosses filesystem boundary")));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(|e| FsCheckError::Io(format!("read {label}: {e}")))?;
        let sha256 = sha256_hex(&bytes);
        let size = bytes.len() as u64;
        let mode = meta.mode() & 0o777;
        let file_id = OsFileId { volume: stable_volume, index: u128::from(meta.ino()) };
        Ok(WorkspaceInspect::RegularFile { bytes, sha256, size, mode, file_id })
    }

    pub fn inspect_path(root: &UndoRootIdentity, rel_path: &str) -> Result<WorkspaceInspect, FsCheckError> {
        let (root_fd, live_dev) = verify_root_identity(root).map_err(FsCheckError::RootUnavailable)?;
        let comps = split_validated_components(rel_path)?;
        let (parents, leaf) = (&comps[..comps.len() - 1], &comps[comps.len() - 1]);
        let parent_fd = match walk_parent_dir(root_fd, live_dev, parents, false)? {
            WalkResult::Dir(fd, _) => fd,
            WalkResult::Missing | WalkResult::NotDirAncestor => return Ok(WorkspaceInspect::Absent),
            WalkResult::Unsafe(msg) => return Ok(WorkspaceInspect::Unsafe(msg)),
        };
        inspect_in_dir(parent_fd.as_raw_fd(), live_dev, root.volume, leaf, rel_path)
    }

    pub fn remove_verified_sibling_file(
        root: &UndoRootIdentity,
        parent_rel: &str,
        leaf: &str,
        expected_file_id: OsFileId,
        expected_sha256: &str,
        expected_size: u64,
    ) -> io::Result<()> {
        let (root_fd, live_dev) = verify_root_identity(root).map_err(io::Error::other)?;
        let parents: Vec<String> =
            if parent_rel.is_empty() { Vec::new() } else { split_validated_components(parent_rel).map_err(|e| io::Error::other(format!("{e:?}")))? };
        let parent_fd = match walk_parent_dir(root_fd, live_dev, &parents, false).map_err(|e| io::Error::other(format!("{e:?}")))? {
            WalkResult::Dir(fd, _) => fd,
            WalkResult::Missing | WalkResult::NotDirAncestor => return Ok(()),
            WalkResult::Unsafe(msg) => return Err(io::Error::other(msg)),
        };
        let c = cstr(leaf)?;
        let raw = unsafe { libc::openat(parent_fd.as_raw_fd(), c.as_ptr(), libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK) };
        if raw < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ENOENT) {
                return Ok(());
            }
            return Err(err);
        }
        let mut file = unsafe { File::from_raw_fd(raw) };
        let meta = file.metadata()?;
        if !meta.file_type().is_file() || meta.dev() != live_dev {
            return Err(io::Error::other("sibling is not a regular file on root filesystem"));
        }
        let live_id = OsFileId { volume: root.volume, index: u128::from(meta.ino()) };
        if live_id != expected_file_id || meta.len() != expected_size {
            return Err(io::Error::other("sibling identity or size changed before removal"));
        }
        let mut bytes = Vec::with_capacity(expected_size as usize);
        file.read_to_end(&mut bytes)?;
        if bytes.len() as u64 != expected_size || sha256_hex(&bytes) != expected_sha256 {
            return Err(io::Error::other("sibling bytes changed before removal"));
        }
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstatat(parent_fd.as_raw_fd(), c.as_ptr(), &mut st, libc::AT_SYMLINK_NOFOLLOW) } != 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ENOENT) {
                return Ok(());
            }
            return Err(err);
        }
        if st.st_dev as u64 != live_dev || u128::from(st.st_ino) != expected_file_id.index {
            return Err(io::Error::other("sibling directory entry changed before removal"));
        }
        if unsafe { libc::unlinkat(parent_fd.as_raw_fd(), c.as_ptr(), 0) } != 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(libc::ENOENT) {
                return Err(err);
            }
        }
        fsync_fd(parent_fd.as_raw_fd())?;
        Ok(())
    }

    fn create_stage_in_dir(
        parent_fd: libc::c_int,
        live_dev: u64,
        stable_volume: u64,
        stage_name: &str,
        stage_rel: &str,
        bytes: &[u8],
        mode: u32,
    ) -> Result<OsFileId, UndoToPointError> {
        // Clean up a stale stage file ONLY if it matches the expected stage blob (never delete an
        // unexpected displaced user file left behind by a crashed swap).
        match inspect_in_dir(parent_fd, live_dev, stable_volume, stage_name, stage_rel).map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })? {
            WorkspaceInspect::Absent => {}
            WorkspaceInspect::RegularFile { sha256, size, mode: existing_mode, .. }
                if size == bytes.len() as u64 && sha256 == sha256_hex(bytes) && mode_matches(existing_mode, mode) =>
            {
                unlinkat_checked(parent_fd, stage_name).map_err(|e| UndoToPointError::Io { detail: format!("remove stale stage {stage_rel}: {e}") })?;
            }
            _ => {
                return Err(UndoToPointError::Conflict {
                    path: stage_rel.to_owned(),
                    detail: format!("unexpected existing staging artifact at {stage_rel}; refusing to overwrite or delete"),
                });
            }
        }
        let c = cstr(stage_name).map_err(|e| UndoToPointError::Io { detail: e.to_string() })?;
        let raw = unsafe {
            libc::openat(
                parent_fd,
                c.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                (mode & 0o777) as libc::c_uint,
            )
        };
        if raw < 0 {
            return Err(UndoToPointError::Io { detail: format!("create stage {stage_name}: {}", io::Error::last_os_error()) });
        }
        let mut f = unsafe { File::from_raw_fd(raw) };
        f.write_all(bytes).map_err(|e| UndoToPointError::Io { detail: format!("write stage: {e}") })?;
        // Explicitly apply desired mode bits bypassing process umask.
        if unsafe { libc::fchmod(f.as_raw_fd(), (mode & 0o777) as libc::mode_t) } != 0 {
            return Err(UndoToPointError::Io { detail: format!("fchmod stage: {}", io::Error::last_os_error()) });
        }
        f.sync_all().map_err(|e| UndoToPointError::Io { detail: format!("sync stage: {e}") })?;
        let meta = f.metadata().map_err(|e| UndoToPointError::Io { detail: e.to_string() })?;
        Ok(OsFileId { volume: stable_volume, index: u128::from(meta.ino()) })
    }

    fn verify_and_unlink_displaced(
        parent_fd: libc::c_int,
        live_dev: u64,
        stable_volume: u64,
        disp_name: &str,
        expected_sha256: &str,
        expected_size: u64,
        expected_mode: u32,
    ) {
        if let Ok(WorkspaceInspect::RegularFile { sha256, size, mode, .. }) = inspect_in_dir(parent_fd, live_dev, stable_volume, disp_name, disp_name)
            && size == expected_size
            && sha256 == expected_sha256
            && mode_matches(mode, expected_mode)
        {
            unlinkat_quiet(parent_fd, disp_name);
            let _ = fsync_fd(parent_fd);
        }
    }

    pub fn install_path_guarded(
        root: &UndoRootIdentity,
        op_dir: &Path,
        op_tag: &str,
        plan: &PathPlan,
        in_flight_displaced: bool,
        hooks: &UndoTestHooks,
    ) -> Result<(), UndoToPointError> {
        let (root_fd, live_dev) =
            verify_root_identity(root).map_err(|detail| UndoToPointError::RootSubstituted { expected_path: root.canonical_path.clone(), detail })?;
        hooks.run_before_install_path(&plan.rel_path, Path::new(&root.canonical_path));

        let comps =
            split_validated_components(&plan.rel_path).map_err(|e| UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: format!("{e:?}") })?;
        let (parents, leaf) = (&comps[..comps.len() - 1], &comps[comps.len() - 1]);
        let need_parent_create = matches!(plan.desired, StoredImage::RegularFile { .. });
        let (parent_fd, newly_created_dirs) = match walk_parent_dir(root_fd, live_dev, parents, need_parent_create)
            .map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })?
        {
            WalkResult::Dir(fd, created) => (fd, created),
            WalkResult::Missing => return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "parent directory is missing".into() }),
            WalkResult::NotDirAncestor => return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "ancestor is not a directory".into() }),
            WalkResult::Unsafe(detail) => return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail }),
        };

        let parent_rel = parent_rel_of(&plan.rel_path);
        let stage_name = install_stage_name(op_tag, &plan.slot_id);
        let disp_name = install_disp_name(op_tag, &plan.slot_id);
        let stage_rel = rel_in_parent(parent_rel, &stage_name);
        let disp_rel = rel_in_parent(parent_rel, &disp_name);
        let mut ev = load_evidence(op_dir, &plan.slot_id)?.unwrap_or_else(|| PathEvidence {
            rel_path: plan.rel_path.clone(),
            slot_id: plan.slot_id.clone(),
            ..PathEvidence::default()
        });
        record_created_dirs(&mut ev, &newly_created_dirs);
        ev.rollback_completed = false;
        ev.rollback_staged_file_id = None;
        ev.rollback_displaced_file_id = None;

        match (&plan.initial, &plan.desired) {
            (StoredImage::Absent, StoredImage::RegularFile { .. }) => {
                let (bytes, mode) = read_verified_blob(op_dir, &plan.desired)?.expect("desired regular file");
                let stage_fid = create_stage_in_dir(parent_fd.as_raw_fd(), live_dev, root.volume, &stage_name, &stage_rel, &bytes, mode)?;
                ev.install_staged_file_id = Some(stage_fid);
                save_evidence(op_dir, &ev)?;
                hooks.run_before_install_place(&plan.rel_path, Path::new(&root.canonical_path));
                if let Err(e) = renameat_noreplace(parent_fd.as_raw_fd(), &stage_name, leaf) {
                    unlinkat_quiet(parent_fd.as_raw_fd(), &stage_name);
                    ev.install_staged_file_id = None;
                    let _ = save_evidence(op_dir, &ev);
                    return Err(if e.raw_os_error() == Some(libc::EEXIST) {
                        UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "destination already exists; refusing to overwrite".into() }
                    } else if is_unsupported_err(&e) {
                        unsafe_replacement_refused(&plan.rel_path, format!("atomic no-replace rename unsupported on {}: {e}", plan.rel_path))
                    } else {
                        UndoToPointError::Io { detail: format!("place {}: {e}", plan.rel_path) }
                    });
                }
                fsync_fd(parent_fd.as_raw_fd())
                    .map_err(|e| UndoToPointError::Io { detail: format!("fsync parent dir after placing {}: {e}", plan.rel_path) })?;
                hooks.trigger_first_fs_effect()?;
                ev.install_completed = true;
                save_evidence(op_dir, &ev)?;
            }
            (StoredImage::RegularFile { sha256: init_sha, size: init_size, mode: init_mode, .. }, StoredImage::Absent) => {
                // Pre-check before displacing.
                match inspect_in_dir(parent_fd.as_raw_fd(), live_dev, root.volume, leaf, &plan.rel_path)
                    .map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })?
                {
                    WorkspaceInspect::RegularFile { sha256, size, mode, .. } if size == *init_size && sha256 == *init_sha && mode_matches(mode, *init_mode) => {
                    }
                    _ => {
                        return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "file changed on disk before guarded removal".into() });
                    }
                }
                renameat_noreplace(parent_fd.as_raw_fd(), leaf, &disp_name).map_err(|e| {
                    if is_unsupported_err(&e) {
                        unsafe_replacement_refused(&plan.rel_path, format!("atomic no-replace rename unsupported on {}: {e}", plan.rel_path))
                    } else {
                        UndoToPointError::Io { detail: format!("displace {}: {e}", plan.rel_path) }
                    }
                })?;
                fsync_fd(parent_fd.as_raw_fd())
                    .map_err(|e| UndoToPointError::Io { detail: format!("fsync parent dir after displacing {}: {e}", plan.rel_path) })?;
                let disp_fid = match inspect_in_dir(parent_fd.as_raw_fd(), live_dev, root.volume, &disp_name, &plan.rel_path)
                    .map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })?
                {
                    WorkspaceInspect::RegularFile { sha256, size, mode, file_id, .. }
                        if size == *init_size && sha256 == *init_sha && mode_matches(mode, *init_mode) =>
                    {
                        file_id
                    }
                    _ => {
                        let restored = renameat_noreplace(parent_fd.as_raw_fd(), &disp_name, leaf).is_ok();
                        let _ = fsync_fd(parent_fd.as_raw_fd());
                        let detail = if restored {
                            "concurrent save raced removal; user bytes preserved".to_owned()
                        } else {
                            format!("concurrent save raced removal; preserved displaced user file at {disp_rel}")
                        };
                        return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail });
                    }
                };
                hooks.trigger_first_fs_effect()?;
                ev.install_displaced_file_id = Some(disp_fid);
                ev.install_completed = true;
                save_evidence(op_dir, &ev)?;
                verify_and_unlink_displaced(parent_fd.as_raw_fd(), live_dev, root.volume, &disp_name, init_sha, *init_size, *init_mode);
                drop(parent_fd);
                prune_empty_ancestors(root, &plan.removable_ancestors);
            }
            (
                StoredImage::RegularFile { sha256: init_sha, size: init_size, mode: init_mode, .. },
                StoredImage::RegularFile { sha256: des_sha, size: des_size, mode: des_mode, .. },
            ) => {
                let (bytes, mode) = read_verified_blob(op_dir, &plan.desired)?.expect("desired regular file");
                let stage_fid = create_stage_in_dir(parent_fd.as_raw_fd(), live_dev, root.volume, &stage_name, &stage_rel, &bytes, mode)?;
                ev.install_staged_file_id = Some(stage_fid);
                save_evidence(op_dir, &ev)?;
                let mut unix_ops = UnixDirOps { parent_fd: parent_fd.as_raw_fd(), live_dev, stable_volume: root.volume };
                let params = ReplaceRegularParams {
                    leaf,
                    rel_path: &plan.rel_path,
                    stage_name: &stage_name,
                    stage_rel: &stage_rel,
                    disp_name: &disp_name,
                    disp_rel: &disp_rel,
                    stage_fid,
                    expected_old_sha: init_sha,
                    expected_old_size: *init_size,
                    expected_old_mode: *init_mode,
                    expected_new_sha: des_sha,
                    expected_new_size: *des_size,
                    expected_new_mode: *des_mode,
                    in_flight_displaced,
                    is_rollback: false,
                    root_path: Path::new(&root.canonical_path),
                };
                let disp_fid = match replace_regular_via_exchange(&mut unix_ops, &params, hooks) {
                    Ok(fid) => fid,
                    Err(err) => {
                        let stage_gone =
                            matches!(inspect_in_dir(parent_fd.as_raw_fd(), live_dev, root.volume, &stage_name, &stage_rel), Ok(WorkspaceInspect::Absent));
                        let disp_gone =
                            matches!(inspect_in_dir(parent_fd.as_raw_fd(), live_dev, root.volume, &disp_name, &disp_rel), Ok(WorkspaceInspect::Absent));
                        let leaf_has_stage = matches!(
                            inspect_in_dir(parent_fd.as_raw_fd(), live_dev, root.volume, leaf, &plan.rel_path),
                            Ok(WorkspaceInspect::RegularFile { file_id, .. }) if file_id == stage_fid
                        );
                        if stage_gone && disp_gone && !leaf_has_stage {
                            ev.install_staged_file_id = None;
                            let _ = save_evidence(op_dir, &ev);
                        }
                        return Err(err);
                    }
                };
                ev.install_displaced_file_id = Some(disp_fid);
                ev.install_completed = true;
                save_evidence(op_dir, &ev)?;
                verify_and_unlink_displaced(parent_fd.as_raw_fd(), live_dev, root.volume, &disp_name, init_sha, *init_size, *init_mode);
            }
            (StoredImage::Absent, StoredImage::Absent) => {}
        }

        hooks.trigger_after_path_installed(&plan.rel_path)?;
        Ok(())
    }

    pub fn finish_installed_cleanup(root: &UndoRootIdentity, op_dir: &Path, op_tag: &str, plan: &PathPlan) -> Result<(), UndoToPointError> {
        let mut ev = load_evidence(op_dir, &plan.slot_id)?.unwrap_or_else(|| PathEvidence {
            rel_path: plan.rel_path.clone(),
            slot_id: plan.slot_id.clone(),
            ..PathEvidence::default()
        });
        if !ev.install_completed {
            ev.install_completed = true;
            save_evidence(op_dir, &ev)?;
        }
        let parent_rel = parent_rel_of(&plan.rel_path);
        let (root_fd, live_dev) =
            verify_root_identity(root).map_err(|detail| UndoToPointError::RootSubstituted { expected_path: root.canonical_path.clone(), detail })?;
        let parents: Vec<String> = if parent_rel.is_empty() {
            Vec::new()
        } else {
            split_validated_components(parent_rel).map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })?
        };
        if let WalkResult::Dir(parent_fd, _) =
            walk_parent_dir(root_fd, live_dev, &parents, false).map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })?
        {
            if let StoredImage::RegularFile { sha256, size, mode, .. } = &plan.initial {
                verify_and_unlink_displaced(parent_fd.as_raw_fd(), live_dev, root.volume, &install_disp_name(op_tag, &plan.slot_id), sha256, *size, *mode);
                verify_and_unlink_displaced(parent_fd.as_raw_fd(), live_dev, root.volume, &install_stage_name(op_tag, &plan.slot_id), sha256, *size, *mode);
            }
            if let StoredImage::RegularFile { sha256, size, mode, .. } = &plan.desired {
                verify_and_unlink_displaced(parent_fd.as_raw_fd(), live_dev, root.volume, &install_stage_name(op_tag, &plan.slot_id), sha256, *size, *mode);
            }
        }
        Ok(())
    }

    pub fn rollback_path_guarded(
        root: &UndoRootIdentity,
        op_dir: &Path,
        op_tag: &str,
        plan: &PathPlan,
        class: &UndoPathClass,
        hooks: &UndoTestHooks,
    ) -> Result<(), UndoToPointError> {
        let (root_fd, live_dev) =
            verify_root_identity(root).map_err(|detail| UndoToPointError::RootSubstituted { expected_path: root.canonical_path.clone(), detail })?;
        let comps =
            split_validated_components(&plan.rel_path).map_err(|e| UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: format!("{e:?}") })?;
        let (parents, leaf) = (&comps[..comps.len() - 1], &comps[comps.len() - 1]);
        let need_parent_create = matches!(plan.initial, StoredImage::RegularFile { .. });
        let parent_fd = match walk_parent_dir(root_fd, live_dev, parents, need_parent_create).map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })? {
            WalkResult::Dir(fd, _) => fd,
            WalkResult::Missing => return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "parent directory is missing".into() }),
            WalkResult::NotDirAncestor => return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "ancestor is not a directory".into() }),
            WalkResult::Unsafe(detail) => return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail }),
        };

        let parent_rel = parent_rel_of(&plan.rel_path);
        let rb_stage_name = rollback_stage_name(op_tag, &plan.slot_id);
        let rb_disp_name = rollback_disp_name(op_tag, &plan.slot_id);
        let inst_disp_name = install_disp_name(op_tag, &plan.slot_id);
        let inst_stage_name = install_stage_name(op_tag, &plan.slot_id);
        let rb_stage_rel = rel_in_parent(parent_rel, &rb_stage_name);
        let rb_disp_rel = rel_in_parent(parent_rel, &rb_disp_name);
        let mut ev = load_evidence(op_dir, &plan.slot_id)?.unwrap_or_else(|| PathEvidence {
            rel_path: plan.rel_path.clone(),
            slot_id: plan.slot_id.clone(),
            ..PathEvidence::default()
        });

        if matches!(class, UndoPathClass::InFlightInstallDisplaced) {
            let StoredImage::RegularFile { sha256: init_sha, size: init_size, mode: init_mode, .. } = &plan.initial else {
                return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "invalid in-flight state".into() });
            };
            let disp_fid = match inspect_in_dir(parent_fd.as_raw_fd(), live_dev, root.volume, &inst_disp_name, &plan.rel_path)
                .map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })?
            {
                WorkspaceInspect::RegularFile { sha256, size, mode, file_id, .. }
                    if size == *init_size && sha256 == *init_sha && mode_matches(mode, *init_mode) =>
                {
                    file_id
                }
                _ => return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "displaced object changed before rollback".into() }),
            };
            if let Err(e) = renameat_noreplace(parent_fd.as_raw_fd(), &inst_disp_name, leaf) {
                return Err(if e.raw_os_error() == Some(libc::EEXIST) {
                    UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "new file arrived; refusing to overwrite on rollback".into() }
                } else if is_unsupported_err(&e) {
                    unsafe_replacement_refused(&plan.rel_path, format!("atomic no-replace rename unsupported on {}: {e}", plan.rel_path))
                } else {
                    UndoToPointError::Io { detail: format!("restore displaced {}: {e}", plan.rel_path) }
                });
            }
            fsync_fd(parent_fd.as_raw_fd()).map_err(|e| UndoToPointError::Io { detail: format!("fsync parent dir after restoring {}: {e}", plan.rel_path) })?;
            if let StoredImage::RegularFile { sha256, size, mode, .. } = &plan.desired {
                verify_and_unlink_displaced(parent_fd.as_raw_fd(), live_dev, root.volume, &inst_stage_name, sha256, *size, *mode);
            }
            hooks.trigger_first_rollback_fs_effect()?;
            ev.install_staged_file_id = None;
            ev.install_completed = false;
            ev.rollback_staged_file_id = Some(disp_fid);
            ev.rollback_completed = true;
            save_evidence(op_dir, &ev)?;
            hooks.trigger_after_rollback_path(&plan.rel_path)?;
            return Ok(());
        }

        match (&plan.desired, &plan.initial) {
            (StoredImage::RegularFile { sha256: des_sha, size: des_size, mode: des_mode, .. }, StoredImage::Absent) => {
                let disp_fid = if matches!(class, UndoPathClass::InFlightRollbackDisplaced) {
                    match inspect_in_dir(parent_fd.as_raw_fd(), live_dev, root.volume, &rb_disp_name, &plan.rel_path)
                        .map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })?
                    {
                        WorkspaceInspect::RegularFile { sha256, size, mode, file_id, .. }
                            if size == *des_size && sha256 == *des_sha && mode_matches(mode, *des_mode) =>
                        {
                            file_id
                        }
                        _ => {
                            return Err(UndoToPointError::Conflict {
                                path: plan.rel_path.clone(),
                                detail: format!("displaced object at {rb_disp_rel} changed before rollback finish; preserved untouched"),
                            });
                        }
                    }
                } else {
                    match inspect_in_dir(parent_fd.as_raw_fd(), live_dev, root.volume, leaf, &plan.rel_path)
                        .map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })?
                    {
                        WorkspaceInspect::RegularFile { sha256, size, mode, .. }
                            if size == *des_size && sha256 == *des_sha && mode_matches(mode, *des_mode) => {}
                        _ => return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "file changed before rollback removal".into() }),
                    }
                    renameat_noreplace(parent_fd.as_raw_fd(), leaf, &rb_disp_name).map_err(|e| {
                        if is_unsupported_err(&e) {
                            unsafe_replacement_refused(&plan.rel_path, format!("atomic no-replace rename unsupported on {}: {e}", plan.rel_path))
                        } else {
                            UndoToPointError::Io { detail: format!("rollback displace {}: {e}", plan.rel_path) }
                        }
                    })?;
                    fsync_fd(parent_fd.as_raw_fd())
                        .map_err(|e| UndoToPointError::Io { detail: format!("fsync parent dir after rollback displacing {}: {e}", plan.rel_path) })?;
                    let disp_fid = match inspect_in_dir(parent_fd.as_raw_fd(), live_dev, root.volume, &rb_disp_name, &plan.rel_path)
                        .map_err(|e| UndoToPointError::Io { detail: format!("{e:?}") })?
                    {
                        WorkspaceInspect::RegularFile { sha256, size, mode, file_id, .. }
                            if size == *des_size && sha256 == *des_sha && mode_matches(mode, *des_mode) =>
                        {
                            file_id
                        }
                        _ => {
                            let restored = renameat_noreplace(parent_fd.as_raw_fd(), &rb_disp_name, leaf).is_ok();
                            let _ = fsync_fd(parent_fd.as_raw_fd());
                            let detail = if restored {
                                "concurrent save raced rollback removal; user bytes preserved".to_owned()
                            } else {
                                format!("concurrent save raced rollback removal; preserved displaced user file at {rb_disp_rel}")
                            };
                            return Err(UndoToPointError::Conflict { path: plan.rel_path.clone(), detail });
                        }
                    };
                    hooks.trigger_first_rollback_fs_effect()?;
                    disp_fid
                };
                ev.install_staged_file_id = None;
                ev.install_completed = false;
                ev.rollback_displaced_file_id = Some(disp_fid);
                ev.rollback_completed = true;
                save_evidence(op_dir, &ev)?;
                verify_and_unlink_displaced(parent_fd.as_raw_fd(), live_dev, root.volume, &rb_disp_name, des_sha, *des_size, *des_mode);
                drop(parent_fd);
                prune_empty_ancestors(root, &ev.install_created_dirs);
            }
            (StoredImage::Absent, StoredImage::RegularFile { .. }) => {
                let (bytes, mode) = read_verified_blob(op_dir, &plan.initial)?.expect("initial regular file");
                let stage_fid = create_stage_in_dir(parent_fd.as_raw_fd(), live_dev, root.volume, &rb_stage_name, &rb_stage_rel, &bytes, mode)?;
                ev.rollback_staged_file_id = Some(stage_fid);
                save_evidence(op_dir, &ev)?;
                if let Err(e) = renameat_noreplace(parent_fd.as_raw_fd(), &rb_stage_name, leaf) {
                    unlinkat_quiet(parent_fd.as_raw_fd(), &rb_stage_name);
                    ev.rollback_staged_file_id = None;
                    let _ = save_evidence(op_dir, &ev);
                    return Err(if e.raw_os_error() == Some(libc::EEXIST) {
                        UndoToPointError::Conflict { path: plan.rel_path.clone(), detail: "new file arrived; refusing to overwrite on rollback".into() }
                    } else if is_unsupported_err(&e) {
                        unsafe_replacement_refused(&plan.rel_path, format!("atomic no-replace rename unsupported on {}: {e}", plan.rel_path))
                    } else {
                        UndoToPointError::Io { detail: format!("rollback place {}: {e}", plan.rel_path) }
                    });
                }
                fsync_fd(parent_fd.as_raw_fd())
                    .map_err(|e| UndoToPointError::Io { detail: format!("fsync parent dir after rollback placing {}: {e}", plan.rel_path) })?;
                hooks.trigger_first_rollback_fs_effect()?;
                ev.install_staged_file_id = None;
                ev.install_completed = false;
                ev.rollback_completed = true;
                save_evidence(op_dir, &ev)?;
                if let StoredImage::RegularFile { sha256, size, mode, .. } = &plan.initial {
                    verify_and_unlink_displaced(parent_fd.as_raw_fd(), live_dev, root.volume, &inst_disp_name, sha256, *size, *mode);
                }
            }
            (
                StoredImage::RegularFile { sha256: des_sha, size: des_size, mode: des_mode, .. },
                StoredImage::RegularFile { sha256: init_sha, size: init_size, mode: init_mode, .. },
            ) => {
                let (bytes, mode) = read_verified_blob(op_dir, &plan.initial)?.expect("initial regular file");
                let stage_fid = create_stage_in_dir(parent_fd.as_raw_fd(), live_dev, root.volume, &rb_stage_name, &rb_stage_rel, &bytes, mode)?;
                ev.rollback_staged_file_id = Some(stage_fid);
                save_evidence(op_dir, &ev)?;
                let mut unix_ops = UnixDirOps { parent_fd: parent_fd.as_raw_fd(), live_dev, stable_volume: root.volume };
                let params = ReplaceRegularParams {
                    leaf,
                    rel_path: &plan.rel_path,
                    stage_name: &rb_stage_name,
                    stage_rel: &rb_stage_rel,
                    disp_name: &rb_disp_name,
                    disp_rel: &rb_disp_rel,
                    stage_fid,
                    expected_old_sha: des_sha,
                    expected_old_size: *des_size,
                    expected_old_mode: *des_mode,
                    expected_new_sha: init_sha,
                    expected_new_size: *init_size,
                    expected_new_mode: *init_mode,
                    in_flight_displaced: matches!(class, UndoPathClass::InFlightRollbackDisplaced),
                    is_rollback: true,
                    root_path: Path::new(&root.canonical_path),
                };
                let rb_disp_fid = replace_regular_via_exchange(&mut unix_ops, &params, hooks)?;
                ev.install_staged_file_id = None;
                ev.install_completed = false;
                ev.rollback_displaced_file_id = Some(rb_disp_fid);
                ev.rollback_completed = true;
                save_evidence(op_dir, &ev)?;
                verify_and_unlink_displaced(parent_fd.as_raw_fd(), live_dev, root.volume, &rb_disp_name, des_sha, *des_size, *des_mode);
                verify_and_unlink_displaced(parent_fd.as_raw_fd(), live_dev, root.volume, &inst_disp_name, init_sha, *init_size, *init_mode);
            }
            (StoredImage::Absent, StoredImage::Absent) => {}
        }

        hooks.trigger_after_rollback_path(&plan.rel_path)?;
        Ok(())
    }

    fn prune_empty_ancestors(root: &UndoRootIdentity, allowed_dirs: &[String]) {
        for rel_dir in sorted_deepest_first(allowed_dirs) {
            let Ok((root_fd, live_dev)) = verify_root_identity(root) else { break };
            let Ok(comps) = split_validated_components(&rel_dir) else { continue };
            let (dir_parents, target_dir) = (&comps[..comps.len() - 1], &comps[comps.len() - 1]);
            let Ok(WalkResult::Dir(parent_fd, _)) = walk_parent_dir(root_fd, live_dev, dir_parents, false) else { continue };
            let Ok(c) = cstr(target_dir) else { continue };
            if unsafe { libc::unlinkat(parent_fd.as_raw_fd(), c.as_ptr(), libc::AT_REMOVEDIR) } == 0 {
                let _ = fsync_fd(parent_fd.as_raw_fd());
            }
        }
    }
}

pub use platform::capture_root_identity;
pub use platform::finish_installed_cleanup;
pub use platform::inspect_path;
pub use platform::install_path_guarded;
pub use platform::remove_verified_sibling_file;
pub use platform::rollback_path_guarded;
pub use platform::verify_root_identity;

#[cfg(test)]
mod tests {
    use super::*;

    /// Defect 6: `is_missing_err` must inspect `io::ErrorKind`, not raw OS error 20/267 on every OS
    /// (raw error 20 on Windows is `ERROR_BAD_UNIT`, not a missing path).
    #[test]
    fn is_missing_err_uses_error_kind_not_raw_os_code_20() {
        assert!(is_missing_err(&io::Error::new(io::ErrorKind::NotFound, "not found")));
        assert!(is_missing_err(&io::Error::new(io::ErrorKind::NotADirectory, "not a directory")));
        #[cfg(windows)]
        {
            let bad_unit = io::Error::from_raw_os_error(20);
            assert!(!is_missing_err(&bad_unit), "Windows ERROR_BAD_UNIT (raw 20, kind {:?}) must not be treated as missing", bad_unit.kind());
        }
    }
}
