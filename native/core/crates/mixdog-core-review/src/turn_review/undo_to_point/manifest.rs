//! Operation-owned durable storage layout, manifest envelope with SHA-256 checksum, and per-path
//! displacement evidence for crash-safe undo-to-point.

use std::path::Path;
use std::path::PathBuf;

use mixdog_core_api::turn_review::UndoCheckpointDisposition;
use mixdog_core_api::turn_review::UndoRootIdentity;
use mixdog_core_api::turn_review::UndoToPointError;
use serde::Deserialize;
use serde::Serialize;
use sha2::Digest;
use sha2::Sha256;

use crate::turn_review::patch::exact_path_key;

pub const MANIFEST_VERSION: u32 = 1;
pub const UNDO_OPS_DIR: &str = "undo-ops";

/// OS-level file object identity (volume/device + file index/inode).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsFileId {
    pub volume: u64,
    pub index: u128,
}

/// One path's image (initial or desired) stored in the operation manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StoredImage {
    Absent,
    RegularFile {
        sha256: String,
        size: u64,
        /// Permission bits on Unix (`0o777` mask); readonly bit encoding on Windows (`0o444` vs `0o644`).
        mode: u32,
        /// Relative path under `<op_dir>/blobs/` (always `<sha256>`).
        blob: String,
    },
}

/// One affected workspace path's full initial and desired image.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathPlan {
    /// Root-relative forward-slashed path.
    pub rel_path: String,
    /// Deterministic short hex slot id (`sha256(op_id + "\0" + exact_path_key(rel_path))[..16]`).
    pub slot_id: String,
    pub initial: StoredImage,
    pub desired: StoredImage,
    /// Root-relative ancestor directories explicitly created by the removed turns that may be
    /// pruned if empty after removing `rel_path`. Never includes pre-existing directories.
    #[serde(default)]
    pub removable_ancestors: Vec<String>,
}

impl PathPlan {
    pub fn is_noop(&self) -> bool {
        self.initial == self.desired
    }
}

/// Per-file review state transition inside a checkpoint record.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStateTransition {
    pub path: String,
    pub old_path: Option<String>,
    pub initial_state: String,
    pub desired_state: String,
}

/// Turn-start state stored for a force-restored path so Reapply verifies the restored disk state.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ForcedStartImage {
    Absent,
    RegularFile {
        sha256: String,
        size: u64,
        mode: u32,
        /// When `Some`, `<op_dir>/blobs/<blob>` holds the turn-start bytes to publish into
        /// `recovery-blobs` (so undo-after-reapply also has exact start bytes).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        blob: Option<String>,
    },
}

/// Pre-undo disk state of a force-restored hand-edited path to publish into the checkpoint's
/// recovery record on install so Reapply brings back the user's exact pre-undo bytes (or absence).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForcedRecoveryUpdate {
    /// Root-relative forward-slashed path.
    pub rel_path: String,
    /// Turn-start state restored by this checkpoint (verified before reapply).
    pub start: ForcedStartImage,
    /// Pre-undo disk state (the user's hand-edited bytes or absence) to restore on reapply.
    pub reapply: StoredImage,
    /// When promoted from a tool-only `record["files"]` entry, names that entry's `path` so
    /// install sets `handledByRecovery: true` and rollback restores the original tool-only entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promoted_tool_file: Option<String>,
}

/// One checkpoint's initial and desired review state in the manifest.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointPlan {
    pub checkpoint_id: String,
    pub disposition: UndoCheckpointDisposition,
    pub initial_revision: u64,
    pub files: Vec<FileStateTransition>,
    /// Recovery paths in this checkpoint whose `state` transitions `"applied"` -> `"reverted"`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recovery_paths: Vec<String>,
    /// Forced hand-edited paths whose pre-undo state is persisted into recovery for Reapply.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub forced_recovery: Vec<ForcedRecoveryUpdate>,
}

/// The verified manifest payload flushed atomically during `prepare`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoManifest {
    pub version: u32,
    pub operation_id: String,
    pub op_tag: String,
    pub session_id: String,
    pub root: UndoRootIdentity,
    pub paths: Vec<PathPlan>,
    pub checkpoints: Vec<CheckpointPlan>,
}

/// On-disk manifest wrapper storing the exact serialized payload and its SHA-256 checksum.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestEnvelope {
    pub version: u32,
    pub sha256: String,
    pub payload_json: String,
}

/// Per-path durable evidence under `<op_dir>/evidence/<slot_id>.json`.
/// Never a progress counter: records only verified OS object identities that tie a workspace
/// object or displacement artifact directly to this operation.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PathEvidence {
    pub rel_path: String,
    pub slot_id: String,
    /// OS `FileId` of the staged desired-image file before placement/swap.
    pub install_staged_file_id: Option<OsFileId>,
    /// OS `FileId` of the verified initial object displaced during install.
    pub install_displaced_file_id: Option<OsFileId>,
    /// True once install finished placing/removing `rel_path` and verified displacement.
    pub install_completed: bool,
    /// OS `FileId` of the staged initial-image file during rollback before placement/swap.
    pub rollback_staged_file_id: Option<OsFileId>,
    /// OS `FileId` of the verified desired object displaced during rollback.
    pub rollback_displaced_file_id: Option<OsFileId>,
    /// True once rollback restored `rel_path` back to initial.
    pub rollback_completed: bool,
    /// Root-relative parent directories newly created by `install_path_guarded` when restoring
    /// `rel_path`; rollback prunes only these directories if empty.
    #[serde(default)]
    pub install_created_dirs: Vec<String>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn operation_tag(operation_id: &str) -> String {
    sha256_hex(operation_id.as_bytes())[..16].to_owned()
}

pub fn slot_id_for(operation_id: &str, rel_path: &str) -> String {
    let key = exact_path_key(rel_path);
    sha256_hex(format!("{operation_id}\0{key}").as_bytes())[..16].to_owned()
}

pub fn ops_root(store_root: &Path) -> PathBuf {
    store_root.join(UNDO_OPS_DIR)
}

pub fn operation_dir(store_root: &Path, session_id: &str, operation_id: &str) -> PathBuf {
    let hash = sha256_hex(format!("{session_id}\0{operation_id}").as_bytes());
    ops_root(store_root).join(&hash[..32])
}

pub fn blobs_dir(op_dir: &Path) -> PathBuf {
    op_dir.join("blobs")
}

pub fn evidence_dir(op_dir: &Path) -> PathBuf {
    op_dir.join("evidence")
}

pub fn manifest_path(op_dir: &Path) -> PathBuf {
    op_dir.join("manifest.json")
}

pub fn settlement_path(op_dir: &Path) -> PathBuf {
    op_dir.join("settled.sha256")
}

pub fn lock_base_path(op_dir: &Path) -> PathBuf {
    op_dir.join("op")
}

pub fn evidence_path(op_dir: &Path, slot_id: &str) -> PathBuf {
    evidence_dir(op_dir).join(format!("{slot_id}.json"))
}

pub fn blob_path(op_dir: &Path, blob_name: &str) -> PathBuf {
    blobs_dir(op_dir).join(blob_name)
}

pub fn install_stage_name(op_tag: &str, slot_id: &str) -> String {
    format!(".mixdog-undo-stage-{op_tag}-{slot_id}")
}

pub fn install_disp_name(op_tag: &str, slot_id: &str) -> String {
    format!(".mixdog-undo-disp-{op_tag}-{slot_id}")
}

pub fn rollback_stage_name(op_tag: &str, slot_id: &str) -> String {
    format!(".mixdog-undo-rbstage-{op_tag}-{slot_id}")
}

pub fn rollback_disp_name(op_tag: &str, slot_id: &str) -> String {
    format!(".mixdog-undo-rbdisp-{op_tag}-{slot_id}")
}

pub fn encode_manifest(manifest: &UndoManifest) -> Result<(Vec<u8>, String), UndoToPointError> {
    let payload_json = serde_json::to_string(manifest).map_err(|e| UndoToPointError::Io { detail: format!("serialize manifest payload: {e}") })?;
    let checksum = sha256_hex(payload_json.as_bytes());
    let envelope = ManifestEnvelope { version: MANIFEST_VERSION, sha256: checksum.clone(), payload_json };
    let bytes = serde_json::to_vec(&envelope).map_err(|e| UndoToPointError::Io { detail: format!("serialize manifest envelope: {e}") })?;
    Ok((bytes, checksum))
}

pub fn decode_manifest(session_id: &str, operation_id: &str, bytes: &[u8]) -> Result<(UndoManifest, String), UndoToPointError> {
    let (manifest, checksum) = decode_stored_manifest(operation_id, bytes)?;
    if manifest.operation_id != operation_id || manifest.session_id != session_id {
        return Err(UndoToPointError::CorruptManifest {
            operation_id: operation_id.to_owned(),
            detail: "manifest session_id, operation_id, or version mismatch".into(),
        });
    }
    Ok((manifest, checksum))
}

pub fn decode_stored_manifest(operation_id: &str, bytes: &[u8]) -> Result<(UndoManifest, String), UndoToPointError> {
    let envelope: ManifestEnvelope = serde_json::from_slice(bytes)
        .map_err(|e| UndoToPointError::CorruptManifest { operation_id: operation_id.to_owned(), detail: format!("invalid manifest JSON: {e}") })?;
    if envelope.version != MANIFEST_VERSION {
        return Err(UndoToPointError::CorruptManifest {
            operation_id: operation_id.to_owned(),
            detail: format!("unsupported manifest version {}", envelope.version),
        });
    }
    let actual = sha256_hex(envelope.payload_json.as_bytes());
    if actual != envelope.sha256 {
        return Err(UndoToPointError::CorruptManifest {
            operation_id: operation_id.to_owned(),
            detail: format!("manifest checksum mismatch: expected {}, got {actual}", envelope.sha256),
        });
    }
    let manifest: UndoManifest = serde_json::from_str(&envelope.payload_json)
        .map_err(|e| UndoToPointError::CorruptManifest { operation_id: operation_id.to_owned(), detail: format!("invalid manifest payload: {e}") })?;
    if manifest.version != MANIFEST_VERSION {
        return Err(UndoToPointError::CorruptManifest {
            operation_id: operation_id.to_owned(),
            detail: "manifest session_id, operation_id, or version mismatch".into(),
        });
    }
    Ok((manifest, envelope.sha256))
}
