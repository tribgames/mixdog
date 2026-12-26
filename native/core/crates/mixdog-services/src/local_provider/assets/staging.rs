use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use mixdog_rt::DurabilityIo;
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use super::super::catalog::{Catalog, RuntimeInstallState, RuntimeSlot, file_has_data, is_newer_runtime_version, is_safe_runtime_version};
use super::super::installations::{IN_PROGRESS_PERCENT_CAP, Progress, progress_percent, runtime_progress};
use super::super::server_process::smoke_check_binary;
use super::download::{
    AssetError, DownloadOptions, Fetcher, check_disk, create_dir_all, download_verified_asset, on_durability_lane, probe, remove_dir_all, remove_forced,
    settled, sha256_file_blocking,
};
use super::receipt::{ExtractedFileRecord, RUNTIME_RECEIPT, record_runtime_verification_with_assets};
use super::{PendingRuntimeDownload, RuntimeReleaseCandidate, RuntimeUpdateError, is_valid_sha256};
use crate::tidy::process::{Processes, RunOptions};

static NEXT_STAGING_ID: AtomicU64 = AtomicU64::new(0);

/// Legacy pre-receipt fallback for `cudart-llama-bin-win-cuda-12.4-x64.zip` (identical across
/// llama.cpp CUDA 12.4 builds including b10621 and b12977), so existing installations never
/// re-download the 391 MB CUDA runtime zip.
const KNOWN_CUDART_WIN_CUDA_12_4_SHA256: &str = "8c79a9b226de4b3cacfd1f83d24f962d0773be79f1e7b75c6af4ded7e32ae1d6";
const KNOWN_CUDART_WIN_CUDA_12_4_FILES: &[(&str, u64, &str)] = &[
    ("cublas64_12.dll", 100_033_536, "e40202fe4223c1cd2d2dce7beec59e1ed61c7801bd827309183be9b50e358f4c"),
    ("cublasLt64_12.dll", 473_551_360, "2a896460bef60ed57ef32b0875812f355a6984e671d638bb632f5e8c1d7a831f"),
    ("cudart64_12.dll", 553_984, "d28e42265da7462162a54da6b7a99ea4fa2caf8139d862bb500db875d0b32dfc"),
];

pub struct StagedRuntime {
    pub staging: PathBuf,
    pub candidate: RuntimeReleaseCandidate,
    pub smoke_output: String,
}

/// Windows builds ship as zips (PowerShell's `Expand-Archive`); the macOS build is a gzipped
/// tarball the system `tar` unpacks.
pub(in crate::local_provider) async fn extract_archive(
    processes: &Processes,
    archive: &Path,
    destination: &Path,
    cancel: &CancellationToken,
) -> Result<(), AssetError> {
    if cancel.is_cancelled() {
        return Err(AssetError::Aborted);
    }
    // The manager starts a child with exactly the environment it is given.
    let mut env: HashMap<String, String> = std::env::vars().collect();
    let (program, args) = if archive.extension().is_some_and(|e| e == "zip") {
        env.insert("MIXDOG_LOCAL_ARCHIVE".into(), archive.to_string_lossy().into_owned());
        env.insert("MIXDOG_LOCAL_DESTINATION".into(), destination.to_string_lossy().into_owned());
        (
            "powershell",
            [
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$ErrorActionPreference = 'Stop'; Expand-Archive -LiteralPath $env:MIXDOG_LOCAL_ARCHIVE -DestinationPath $env:MIXDOG_LOCAL_DESTINATION -Force",
            ]
            .map(str::to_owned)
            .to_vec(),
        )
    } else {
        ("tar", vec!["-xzf".to_owned(), archive.to_string_lossy().into_owned(), "-C".to_owned(), destination.to_string_lossy().into_owned()])
    };
    let mut options = RunOptions::new(destination);
    options.env = Some(&env);
    options.cancel = Some(cancel);
    options.timeout = Duration::ZERO;
    let output = processes.run(program, &args, options).await;
    if cancel.is_cancelled() {
        return Err(AssetError::Aborted);
    }
    if output.code == 0 {
        return Ok(());
    }
    if output.code == -1 && !output.error.is_empty() {
        return Err(AssetError::Other(format!("[local-provider] runtime extraction failed: {}", output.error)));
    }
    let tail = log_tail(&output.combined);
    Err(AssetError::Other(format!(
        "[local-provider] runtime extraction failed: {}",
        if tail.is_empty() { format!("status {}", output.code) } else { tail.to_owned() }
    )))
}

/// `log.slice(-16384)`: the last 16384 UTF-16 units; a pair cut in half is dropped whole.
fn log_tail(log: &str) -> &str {
    let (mut units, mut from) = (0, log.len());
    for (at, c) in log.char_indices().rev() {
        units += c.len_utf16();
        if units > 16_384 {
            break;
        }
        from = at;
    }
    &log[from..]
}

fn is_safe_relative_path(rel: &str) -> bool {
    let path = Path::new(rel);
    !rel.is_empty() && !path.is_absolute() && path.components().all(|c| matches!(c, Component::Normal(_)))
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn installed_runtime_dirs_blocking(runtime_root: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(runtime_root) else { return Vec::new() };
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| e.file_name().to_str().is_some_and(is_safe_runtime_version))
        .map(|e| e.path())
        .collect();
    dirs.sort();
    dirs
}

/// Finds a sibling installed runtime directory that already contains every extracted file of
/// `asset_sha256`. When `verify_hashes` is false, checks only file existence and exact byte size
/// (fast path for update checks); when true, cryptographically verifies every file's SHA-256.
#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
pub(super) fn find_reusable_asset_blocking(runtime_root: &Path, asset_sha256: &str, verify_hashes: bool) -> Option<(PathBuf, Vec<ExtractedFileRecord>)> {
    let sha = asset_sha256.to_lowercase();
    for dir in installed_runtime_dirs_blocking(runtime_root) {
        if let Ok(bytes) = fs::read(dir.join(RUNTIME_RECEIPT))
            && let Ok(receipt) = serde_json::from_slice::<Value>(&bytes)
            && let Some(records_val) = receipt.pointer(&format!("/extractedAssets/{sha}"))
            && let Ok(records) = serde_json::from_value::<Vec<ExtractedFileRecord>>(records_val.clone())
            && !records.is_empty()
        {
            let all_ok = records.iter().all(|rec| {
                if !is_safe_relative_path(&rec.path) || !is_valid_sha256(&rec.sha256) {
                    return false;
                }
                let path = dir.join(&rec.path);
                let Ok(meta) = fs::metadata(&path) else { return false };
                if !meta.is_file() || meta.len() != rec.size {
                    return false;
                }
                if !verify_hashes {
                    return true;
                }
                sha256_file_blocking(&path).is_ok_and(|h| h == rec.sha256.to_lowercase())
            });
            if all_ok {
                return Some((dir, records));
            }
        }
        if sha == KNOWN_CUDART_WIN_CUDA_12_4_SHA256 {
            let mut records = Vec::with_capacity(KNOWN_CUDART_WIN_CUDA_12_4_FILES.len());
            let mut all_ok = true;
            for (name, size, expected_sha) in KNOWN_CUDART_WIN_CUDA_12_4_FILES {
                let path = dir.join(name);
                let Ok(meta) = fs::metadata(&path) else {
                    all_ok = false;
                    break;
                };
                if !meta.is_file() || meta.len() != *size {
                    all_ok = false;
                    break;
                }
                if verify_hashes && !sha256_file_blocking(&path).is_ok_and(|h| h == *expected_sha) {
                    all_ok = false;
                    break;
                }
                records.push(ExtractedFileRecord { path: (*name).to_owned(), size: *size, sha256: (*expected_sha).to_owned() });
            }
            if all_ok {
                return Some((dir, records));
            }
        }
    }
    None
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn copy_or_hardlink_reused_files_blocking(source_dir: &Path, staging: &Path, records: &[ExtractedFileRecord]) -> std::io::Result<()> {
    for rec in records {
        let src = source_dir.join(&rec.path);
        let dst = staging.join(&rec.path);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        if dst.exists() {
            let _ = fs::remove_file(&dst);
        }
        if fs::hard_link(&src, &dst).is_err() {
            fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn snapshot_dir_files_blocking(root: &Path) -> HashMap<String, (u64, Option<std::time::SystemTime>)> {
    let mut out = HashMap::new();
    for entry in walkdir::WalkDir::new(root).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else { continue };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if let Ok(meta) = entry.metadata() {
            out.insert(rel_str, (meta.len(), meta.modified().ok()));
        }
    }
    out
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn record_extracted_diff_blocking(root: &Path, before: &HashMap<String, (u64, Option<std::time::SystemTime>)>) -> std::io::Result<Vec<ExtractedFileRecord>> {
    let mut records = Vec::new();
    for entry in walkdir::WalkDir::new(root).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else { continue };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if rel_str == RUNTIME_RECEIPT {
            continue;
        }
        let meta = entry.metadata()?;
        let sig = (meta.len(), meta.modified().ok());
        if before.get(&rel_str) != Some(&sig) {
            let sha256 = sha256_file_blocking(entry.path())?;
            records.push(ExtractedFileRecord { path: rel_str, size: meta.len(), sha256 });
        }
    }
    records.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(records)
}

/// An extraction step's failure; a cancel stays an abort.
fn extract_error(error: AssetError) -> RuntimeUpdateError {
    match error {
        AssetError::Aborted => RuntimeUpdateError::download_failed("aborted"),
        other => RuntimeUpdateError::extract_failed(other.to_string()),
    }
}

fn map_download_error(error: AssetError) -> RuntimeUpdateError {
    match error {
        AssetError::DigestMismatch(name) => RuntimeUpdateError::hash_mismatch(format!("SHA-256 mismatch for {name}")),
        AssetError::DiskCritical(free) => RuntimeUpdateError { free_bytes: Some(free), ..RuntimeUpdateError::download_failed(error.to_string()) },
        other => RuntimeUpdateError::download_failed(other.to_string()),
    }
}

pub struct StageRuntimeOpts<'a> {
    pub job_kind: &'a str,
    pub check_disk_space: bool,
    pub progress: Progress,
    pub cancel: CancellationToken,
}

/// Downloads missing assets, reuses verified local assets (such as an identical `cudart` zip),
/// extracts into a fresh staging directory beside the current runtime, runs `llama-server --version`
/// as a model-free smoke check, and writes the verification receipt. Never switches the active runtime.
pub async fn stage_and_verify_runtime(
    catalog: &Arc<Catalog>,
    fetcher: &dyn Fetcher,
    processes: &Processes,
    candidate: &RuntimeReleaseCandidate,
    opts: StageRuntimeOpts<'_>,
) -> Result<StagedRuntime, RuntimeUpdateError> {
    let StageRuntimeOpts { job_kind, check_disk_space, progress, cancel } = opts;
    let durability = processes.durability();
    if cancel.is_cancelled() {
        return Err(RuntimeUpdateError::download_failed("aborted"));
    }
    if !is_safe_runtime_version(&candidate.version) || candidate.assets.is_empty() || candidate.executable.is_empty() {
        return Err(RuntimeUpdateError::no_asset("runtime candidate has no valid platform assets"));
    }
    let total_bytes = candidate.total_bytes.max(1);
    let required_bytes = candidate.download_bytes.max(0);
    check_disk(durability, check_disk_space, &catalog.runtime_root(), required_bytes).await.map_err(map_download_error)?;
    let staging = catalog.runtime_root().join(format!(".staging-{}-{}", std::process::id(), NEXT_STAGING_ID.fetch_add(1, Ordering::Relaxed)));
    let downloads = catalog.runtime_root().join(".downloads");
    remove_dir_all(durability, &staging).await.map_err(|e| RuntimeUpdateError::download_failed(e.to_string()))?;
    create_dir_all(durability, &staging).await.map_err(|e| RuntimeUpdateError::download_failed(e.to_string()))?;
    {
        let pending = PendingRuntimeDownload { kind: job_kind.to_owned(), candidate: candidate.clone() };
        let catalog_write = catalog.clone();
        let _ = probe(durability, move || catalog_write.write_pending_runtime_download_blocking(&pending)).await;
    }
    let entry = candidate.manifest_entry();
    let result: Result<StagedRuntime, RuntimeUpdateError> = async {
        let mut completed = 0i64;
        let mut extracted_assets: HashMap<String, Vec<ExtractedFileRecord>> = HashMap::new();
        for asset in &candidate.assets {
            if cancel.is_cancelled() {
                return Err(RuntimeUpdateError::download_failed("aborted"));
            }
            let runtime_root = catalog.runtime_root();
            let sha = asset.sha256.clone();
            let staging_for_reuse = staging.clone();
            let reused = on_durability_lane(durability, &cancel, move || {
                let Some((source_dir, records)) = find_reusable_asset_blocking(&runtime_root, &sha, true) else {
                    return Ok(None);
                };
                copy_or_hardlink_reused_files_blocking(&source_dir, &staging_for_reuse, &records)?;
                Ok(Some(records))
            })
            .await
            .map_err(extract_error)?;
            if let Some(records) = reused {
                let after = completed + asset.size;
                progress(runtime_progress("reusing", Some(after), Some(total_bytes), progress_percent(after, total_bytes)));
                extracted_assets.insert(asset.sha256.clone(), records);
                completed = after;
                continue;
            }
            let archive = downloads.join(&asset.name);
            let (done, progress_cb) = (completed, progress.clone());
            let on_progress: Progress = std::sync::Arc::new(move |p: Map<String, Value>| {
                let got = done + p.get("receivedBytes").and_then(Value::as_i64).unwrap_or(0);
                let stage = p.get("stage").and_then(Value::as_str).unwrap_or("downloading");
                progress_cb(runtime_progress(stage, Some(got), Some(total_bytes), progress_percent(got, total_bytes)));
            });
            download_verified_asset(
                fetcher,
                &asset.to_json(),
                &archive,
                DownloadOptions { on_progress: Some(on_progress), cancel: cancel.clone(), check_disk: check_disk_space, ..DownloadOptions::new(durability) },
            )
            .await
            .map_err(map_download_error)?;
            let after = completed + asset.size;
            progress(runtime_progress("extracting", Some(after), Some(total_bytes), progress_percent(after, total_bytes)));
            let before_staging = staging.clone();
            let before = on_durability_lane(durability, &cancel, move || Ok(snapshot_dir_files_blocking(&before_staging))).await.map_err(extract_error)?;
            extract_archive(processes, &archive, &staging, &cancel).await.map_err(extract_error)?;
            let after_staging = staging.clone();
            let diff = on_durability_lane(durability, &cancel, move || record_extracted_diff_blocking(&after_staging, &before)).await.map_err(extract_error)?;
            if !diff.is_empty() {
                extracted_assets.insert(asset.sha256.clone(), diff);
            }
            completed = after;
        }
        let server_exe = staging.join(&candidate.executable);
        let check_exe = server_exe.clone();
        let usable = on_durability_lane(durability, &cancel, move || Ok(file_has_data(&check_exe))).await.map_err(extract_error)?;
        if !usable {
            return Err(RuntimeUpdateError::extract_failed(format!("runtime archive did not produce a usable {}", candidate.executable)));
        }
        progress(runtime_progress("verifying", Some(total_bytes), Some(total_bytes), Some(IN_PROGRESS_PERCENT_CAP)));
        let smoke_output = smoke_check_binary(processes, &server_exe, &staging, &cancel)
            .await
            .map_err(|e| if cancel.is_cancelled() { RuntimeUpdateError::download_failed("aborted") } else { RuntimeUpdateError::smoke_failed(e) })?;
        record_runtime_verification_with_assets(durability, &staging, &entry, &candidate.version, &candidate.executable, &extracted_assets, &cancel)
            .await
            .map_err(map_download_error)?;
        if cancel.is_cancelled() {
            return Err(RuntimeUpdateError::download_failed("aborted"));
        }
        Ok(StagedRuntime { staging: staging.clone(), candidate: candidate.clone(), smoke_output })
    }
    .await;
    if let Err(ref err) = result {
        let _ = remove_dir_all(durability, &staging).await;
        if err.detail != "aborted" {
            let catalog_clear = catalog.clone();
            let _ = probe(durability, move || catalog_clear.clear_pending_runtime_download_blocking()).await;
        }
    }
    result
}

pub async fn cleanup_staged_runtime(durability: DurabilityIo, staging: &Path) {
    let _ = remove_dir_all(durability, staging).await;
}

/// Switches a verified staged runtime into `runtime/<version>`, updates `runtime/state.json`
/// keeping the previous runtime, and prunes any older runtimes so at most two remain on disk.
/// Caller MUST hold the exclusive idle switch guard and have stopped `ServerProcess`.
#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
pub async fn commit_staged_runtime_on_disk(
    catalog: &Arc<Catalog>,
    staged: StagedRuntime,
    mark_applied_pin: Option<String>,
) -> Result<RuntimeInstallState, RuntimeUpdateError> {
    let lane = catalog.lane();
    let catalog = catalog.clone();
    let staging = staged.staging;
    let candidate = staged.candidate;
    settled(lane, move || {
        let raw_prev_state = catalog.read_raw_runtime_state_blocking();
        let can_prune = catalog.raw_state_allows_pruning(raw_prev_state.as_ref());
        let prev_state = catalog.read_runtime_state_blocking(&candidate.platform_key);
        let target = catalog.runtime_dir_for(&candidate.version);
        let backup =
            catalog.runtime_root().join(format!(".replacing-{}-{}-{}", candidate.version, std::process::id(), NEXT_STAGING_ID.fetch_add(1, Ordering::Relaxed)));
        let had_target = target.exists();
        if had_target && let Err(error) = fs::rename(&target, &backup) {
            let _ = remove_forced(&staging, true);
            return Err(error);
        }
        if let Err(error) = fs::rename(&staging, &target) {
            if had_target {
                let _ = fs::rename(&backup, &target);
            }
            let _ = remove_forced(&staging, true);
            return Err(error);
        }
        let same_version = prev_state.active.as_ref().is_some_and(|a| a.version == candidate.version);
        let new_active = RuntimeSlot { version: candidate.version.clone(), release: candidate.release.clone(), executable: candidate.executable.clone() };
        let new_previous = if same_version { prev_state.previous } else { prev_state.active };
        let manifest_pin = catalog.runtime_version();
        let applied_pin = if let Some(pin) = mark_applied_pin {
            Some(pin)
        } else if !manifest_pin.is_empty() && (candidate.version == manifest_pin || is_newer_runtime_version(&candidate.version, manifest_pin)) {
            Some(manifest_pin.to_owned())
        } else {
            prev_state.applied_pin
        };
        let new_state = RuntimeInstallState { schema: 1, active: Some(new_active), previous: new_previous, applied_pin };
        if let Err(error) = catalog.write_runtime_state_blocking(&new_state) {
            let _ = remove_forced(&target, true);
            if had_target {
                let _ = fs::rename(&backup, &target);
            }
            return Err(error);
        }
        if had_target {
            let _ = remove_forced(&backup, true);
        }
        if can_prune {
            let keep: HashSet<&str> = new_state.active.as_ref().into_iter().chain(new_state.previous.as_ref()).map(|s| s.version.as_str()).collect();
            for dir in installed_runtime_dirs_blocking(&catalog.runtime_root()) {
                if let Some(name) = dir.file_name().and_then(|n| n.to_str())
                    && !keep.contains(name)
                {
                    let _ = remove_forced(&dir, true);
                }
            }
        }
        let _ = remove_forced(&catalog.runtime_root().join(".downloads"), true);
        Ok(new_state)
    })
    .await
    .map_err(|e| RuntimeUpdateError::download_failed(format!("could not switch runtime directory: {e}")))
}
