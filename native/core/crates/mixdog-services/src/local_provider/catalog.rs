//! The local-provider catalog: the pinned manifest (llama.cpp runtime per platform, bundled
//! models), registered models, on-disk layout and the public model rows the settings dialog
//! renders. Layout under `<data>/local-provider/`: `runtime/<version>`, `models/<filename>`,
//! `context/`, `registered-models.json`.

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use mixdog_rt::DurabilityIo;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::assets::{AssetError, RUNTIME_RECEIPT, probe};
use super::context::{ContextLimits, local_context_settings};
use super::hardware::{Hardware, HardwareProbe, host_platform_key};
use super::model_state::ModelState;
use super::registered_models::RegisteredModels;

const MANIFEST: &str = include_str!("../../data/local-provider-manifest.json");
const DISK_HEADROOM_BYTES: i64 = 1024 * 1024 * 1024;
pub const LOCAL_PROVIDER_ID: &str = "mixdog-local";
pub const LOCAL_PROVIDER_BUILTIN_ID: &str = "localProvider";
pub const RUNTIME_STATE_FILE: &str = "state.json";
pub const RUNTIME_PENDING_DOWNLOAD_FILE: &str = "pending.json";
static NEXT_STATE_TMP_ID: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeAssetSpec {
    pub name: String,
    pub url: String,
    pub size: i64,
    pub sha256: String,
}

impl RuntimeAssetSpec {
    pub fn to_json(&self) -> Value {
        json!({"name": self.name, "url": self.url, "size": self.size, "sha256": self.sha256})
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeReleaseCandidate {
    pub version: String,
    pub release: Option<String>,
    pub platform_key: String,
    pub executable: String,
    pub backend: String,
    pub assets: Vec<RuntimeAssetSpec>,
    pub total_bytes: i64,
    pub download_bytes: i64,
    pub reused_assets: Vec<String>,
}

impl RuntimeReleaseCandidate {
    pub fn manifest_entry(&self) -> Value {
        json!({
            "key": self.platform_key,
            "executable": self.executable,
            "backend": self.backend,
            "downloadBytes": self.total_bytes,
            "assets": self.assets.iter().map(RuntimeAssetSpec::to_json).collect::<Vec<_>>(),
        })
    }
}

/// Persisted under `runtime/.downloads/pending.json` while a runtime install/update/migration
/// is downloading so partial `.part` archives survive restart with their job kind intact.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingRuntimeDownload {
    pub kind: String,
    pub candidate: RuntimeReleaseCandidate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuntimeSlot {
    pub version: String,
    #[serde(default)]
    pub release: Option<String>,
    pub executable: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeInstallState {
    #[serde(default = "runtime_state_schema")]
    pub schema: u32,
    #[serde(default)]
    pub active: Option<RuntimeSlot>,
    #[serde(default)]
    pub previous: Option<RuntimeSlot>,
    #[serde(default)]
    pub applied_pin: Option<String>,
}

fn runtime_state_schema() -> u32 {
    1
}

/// Validates a llama.cpp runtime tag used as a directory name under `runtime/`.
pub fn is_safe_runtime_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 64
        && !version.starts_with('.')
        && !version.contains("..")
        && version.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Expected executable path inside `runtime/<version>/` for a supported host platform.
pub fn platform_executable_for(platform_key: &str, version: &str) -> Option<String> {
    match platform_key {
        "win32-x64-nvidia" => Some("llama-server.exe".into()),
        "darwin-arm64-metal" => Some(format!("llama-{version}/llama-server")),
        _ => None,
    }
}

fn parse_build_number(version: &str) -> Option<u64> {
    let digits = version.strip_prefix('b')?;
    (!digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())).then(|| digits.parse::<u64>().ok()).flatten()
}

fn build_number_key(version: &str) -> (u8, u64, &str) {
    if let Some(num) = parse_build_number(version) { (1, num, version) } else { (0, 0, version) }
}

/// Returns `true` only when both versions are `bNNNN` builds and `candidate` is strictly newer than `current`.
pub(super) fn is_newer_runtime_version(candidate: &str, current: &str) -> bool {
    matches!(
        (parse_build_number(candidate), parse_build_number(current)),
        (Some(cand_num), Some(curr_num)) if cand_num > curr_num
    )
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn parse_replacing_version(dir_name: &str, dir_path: &Path) -> Option<String> {
    if let Some(rest) = dir_name.strip_prefix(".replacing-")
        && let Some((head, seq)) = rest.rsplit_once('-')
        && !seq.is_empty()
        && seq.bytes().all(|b| b.is_ascii_digit())
        && let Some((version, pid)) = head.rsplit_once('-')
        && !pid.is_empty()
        && pid.bytes().all(|b| b.is_ascii_digit())
        && is_safe_runtime_version(version)
    {
        return Some(version.to_owned());
    }
    fs::read(dir_path.join(RUNTIME_RECEIPT))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|receipt| receipt["version"].as_str().map(str::to_owned))
        .filter(|v| is_safe_runtime_version(v))
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn dir_has_usable_runtime(dir: &Path, platform_key: &str, version: &str) -> bool {
    if let Ok(bytes) = fs::read(dir.join(RUNTIME_RECEIPT))
        && let Ok(receipt) = serde_json::from_slice::<Value>(&bytes)
        && let Some(exe) = receipt["executable"].as_str().filter(|s| !s.is_empty())
        && file_has_data(&dir.join(exe))
    {
        return true;
    }
    if let Some(exe) = platform_executable_for(platform_key, version)
        && file_has_data(&dir.join(exe))
    {
        return true;
    }
    if platform_key == "darwin-arm64-metal" && file_has_data(&dir.join("llama-server")) {
        return true;
    }
    false
}

/// An install check for a downloaded binary or model: false when `path` is absent or its first
/// bytes hold no data (empty, or NUL-filled by a crash that committed the size but not the
/// bytes). A file that exists but cannot be read right now still counts as present.
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "runs as a durability-lane job")]
pub fn file_has_data(path: &Path) -> bool {
    let mut file = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) => return !matches!(e.kind(), std::io::ErrorKind::NotFound) && e.raw_os_error() != Some(20),
    };
    let mut head = [0u8; 4096];
    match file.read(&mut head) {
        Ok(n) => head[..n].iter().any(|b| *b != 0),
        Err(_) => true,
    }
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
pub fn exact_file(path: &Path, size: i64) -> bool {
    fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() as i64 == size) && file_has_data(path)
}

/// Free bytes on the volume that holds `path` (or its nearest existing parent).
#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
pub fn available_bytes(path: &Path) -> Option<i64> {
    let mut candidate = path.to_path_buf();
    loop {
        if candidate.exists() {
            return free_space(&candidate);
        }
        if !candidate.pop() {
            return None;
        }
    }
}

#[cfg(unix)]
fn free_space(path: &Path) -> Option<i64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: `c` is NUL-terminated and `stat` is a valid out-pointer.
    (unsafe { libc::statvfs(c.as_ptr(), &mut stat) } == 0).then(|| (stat.f_bavail as i64).saturating_mul(stat.f_frsize as i64))
}

#[cfg(windows)]
fn free_space(path: &Path) -> Option<i64> {
    use std::os::windows::ffi::OsStrExt;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut free: u64 = 0;
    // SAFETY: `wide` is NUL-terminated and `free` is a valid out-pointer; the others may be null.
    let ok = unsafe { windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW(wide.as_ptr(), &mut free, std::ptr::null_mut(), std::ptr::null_mut()) };
    (ok != 0).then_some(free.min(i64::MAX as u64) as i64)
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
pub fn ensure_disk_space(path: &Path, required: i64) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|e| e.to_string())?;
    match available_bytes(path) {
        Some(available) if available < required + DISK_HEADROOM_BYTES => {
            Err(format!("[local-provider] not enough free disk space: requires {} bytes", required + DISK_HEADROOM_BYTES))
        }
        _ => Ok(()),
    }
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
pub fn partial_asset_bytes(destination: &Path, size: i64) -> i64 {
    let mut name = destination.as_os_str().to_owned();
    name.push(".part");
    fs::metadata(PathBuf::from(name)).ok().filter(|m| m.is_file() && m.len() as i64 <= size).map_or(0, |m| m.len() as i64)
}

pub struct Catalog {
    pub data_dir: PathBuf,
    manifest: Value,
    pub registry: Arc<RegisteredModels>,
    pub hardware: Arc<HardwareProbe>,
    pub state: Arc<ModelState>,
    lane: DurabilityIo,
}

fn local_local_context(entry: &Value, data_dir: &Path) -> Result<Value, super::context::ContextError> {
    local_context_settings(&Catalog::context_limits(entry), data_dir)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn nul_filled_files_are_not_installed() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("w.gguf");
        fs::write(&p, vec![0u8; 100]).unwrap();
        assert!(!exact_file(&p, 100));
        fs::write(&p, vec![1u8; 100]).unwrap();
        assert!(exact_file(&p, 100) && !exact_file(&p, 99));
        assert!(!file_has_data(&dir.path().join("missing")));
        assert!(available_bytes(&dir.path().join("a/b/c")).is_some());
    }

    /// Defect caught: semver/string fallbacks in `is_newer_runtime_version` could offer a downgrade or non-build tag as an update.
    #[test]
    fn is_newer_runtime_version_compares_only_build_numbers() {
        assert!(is_newer_runtime_version("b12977", "b10621"));
        assert!(!is_newer_runtime_version("b10621", "b12977"));
        assert!(!is_newer_runtime_version("b12977", "b12977"));
        assert!(!is_newer_runtime_version("2.0.0", "1.0.0"));
        assert!(!is_newer_runtime_version("v2.0.0", "b10621"));
        assert!(!is_newer_runtime_version("z99999", "b10621"));
        assert!(!is_newer_runtime_version("b12977", "1.0.0"));
        assert!(!is_newer_runtime_version("b", "b1"));
        assert!(!is_newer_runtime_version("b12a", "b1"));
    }

    pub(crate) fn catalog(dir: &Path) -> Arc<Catalog> {
        Arc::new(Catalog::new(
            dir,
            HardwareProbe::new("windows", "x86_64", None, crate::tidy::process::Processes::for_tests()),
            Arc::new(ModelState::default()),
            mixdog_rt::testing::tokens().durability_io,
        ))
    }
    #[test]
    fn the_bundled_manifest_describes_runtime_and_models() {
        let dir = tempfile::tempdir().unwrap();
        let c = catalog(dir.path());
        assert_eq!(c.runtime_version(), "b12977");
        assert_eq!(c.runtime_release(), Some("v1.1.1"));
        let win = c.runtime_platform_entry("win32-x64-nvidia").unwrap();
        assert_eq!(win["executable"], "llama-server.exe");
        assert!(c.runtime_platform_entry("").is_none());
        assert_eq!(c.runtime_executable("win32-x64-nvidia").unwrap(), dir.path().join("local-provider/runtime/b12977/llama-server.exe"));
        assert_eq!(c.model_entry("qwen3.8-27b-q4-k-m").unwrap()["contextWindow"], 32768);
        assert!(c.model_entry("nope").is_none());
    }
    #[tokio::test]
    async fn status_reports_partial_downloads_and_install_state() {
        let dir = tempfile::tempdir().unwrap();
        let c = catalog(dir.path());
        let status = c.status(Some("win32-x64-nvidia")).await.unwrap();
        assert_eq!(status["platformSupported"], true);
        assert_eq!(status["runtime"]["installed"], false);
        assert_eq!(status["runtime"]["backend"], "CUDA 12.4");
        let model = &status["models"][0];
        assert_eq!((model["installed"].clone(), model["present"].clone(), model["compatible"].clone()), (json!(false), json!(false), json!(false)));
        assert_eq!(model["remainingDownloadBytes"], model["sizeBytes"]);
        assert_eq!(model["contextWindow"], 32768);
        // A partial download shortens the remaining bytes.
        let weights = c.model_path(&c.model_entry("qwen3.8-27b-q4-k-m").unwrap());
        fs::create_dir_all(weights.parent().unwrap()).unwrap();
        fs::write(format!("{}.part", weights.display()), vec![1u8; 1000]).unwrap();
        assert_eq!(c.status(Some("win32-x64-nvidia")).await.unwrap()["models"][0]["remainingDownloadBytes"], 18_973_870_432i64 - 1000);
    }
}

impl Catalog {
    /// `lane` is the durability lane every file-system query of the catalog runs on.
    pub fn new(data_dir: &Path, hardware: Arc<HardwareProbe>, state: Arc<ModelState>, lane: DurabilityIo) -> Self {
        Self::with_manifest(data_dir, serde_json::from_str(MANIFEST).expect("the bundled manifest is valid JSON"), hardware, state, lane)
    }

    pub(crate) fn with_manifest(data_dir: &Path, manifest: Value, hardware: Arc<HardwareProbe>, state: Arc<ModelState>, lane: DurabilityIo) -> Self {
        Self { data_dir: data_dir.to_owned(), manifest, registry: Arc::new(RegisteredModels::new(data_dir, lane)), hardware, state, lane }
    }

    pub fn lane(&self) -> DurabilityIo {
        self.lane
    }

    pub fn runtime_root(&self) -> PathBuf {
        self.data_dir.join("local-provider").join("runtime")
    }
    pub fn model_root(&self) -> PathBuf {
        self.data_dir.join("local-provider").join("models")
    }
    pub fn runtime_version(&self) -> &str {
        self.manifest["runtime"]["version"].as_str().unwrap_or("")
    }
    pub fn runtime_release(&self) -> Option<&str> {
        self.manifest["runtime"]["release"].as_str().filter(|s| !s.is_empty())
    }
    pub fn runtime_directory(&self) -> PathBuf {
        self.runtime_root().join(self.runtime_version())
    }
    pub fn runtime_dir_for(&self, version: &str) -> PathBuf {
        self.runtime_root().join(version)
    }
    pub fn runtime_state_path(&self) -> PathBuf {
        self.runtime_root().join(RUNTIME_STATE_FILE)
    }
    pub fn runtime_pending_download_path(&self) -> PathBuf {
        self.runtime_root().join(".downloads").join(RUNTIME_PENDING_DOWNLOAD_FILE)
    }

    #[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
    pub fn read_pending_runtime_download_blocking(&self) -> Option<PendingRuntimeDownload> {
        let bytes = fs::read(self.runtime_pending_download_path()).ok()?;
        let pending: PendingRuntimeDownload = serde_json::from_slice(&bytes).ok()?;
        if !matches!(pending.kind.as_str(), "pinned_install" | "pin_migration" | "user_update")
            || !is_safe_runtime_version(&pending.candidate.version)
            || pending.candidate.assets.is_empty()
        {
            return None;
        }
        Some(pending)
    }

    #[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "runs as a durability-lane job")]
    pub fn write_pending_runtime_download_blocking(&self, pending: &PendingRuntimeDownload) -> std::io::Result<()> {
        let dir = self.runtime_root().join(".downloads");
        fs::create_dir_all(&dir)?;
        let path = self.runtime_pending_download_path();
        let bytes = serde_json::to_vec_pretty(pending).map_err(std::io::Error::other)?;
        let seq = NEXT_STATE_TMP_ID.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".{RUNTIME_PENDING_DOWNLOAD_FILE}.tmp.{}.{seq}", std::process::id()));
        let res = (|| -> std::io::Result<()> {
            let mut file = fs::File::create(&tmp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, &path)?;
            Ok(())
        })();
        if res.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        res
    }

    #[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
    pub fn clear_pending_runtime_download_blocking(&self) {
        let _ = fs::remove_file(self.runtime_pending_download_path());
    }

    #[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
    pub(super) fn slot_present(&self, slot: &RuntimeSlot) -> bool {
        if !is_safe_runtime_version(&slot.version) || slot.executable.is_empty() {
            return false;
        }
        let path = self.runtime_dir_for(&slot.version).join(&slot.executable);
        file_has_data(&path)
    }

    /// Reads and parses `runtime/state.json` verbatim without dropping unreadable slots.
    /// Returns `None` when the file is missing, unreadable, or invalid JSON.
    #[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
    pub(super) fn read_raw_runtime_state_blocking(&self) -> Option<RuntimeInstallState> {
        let bytes = fs::read(self.runtime_state_path()).ok()?;
        serde_json::from_slice(&bytes).ok()
    }

    /// Returns true only when `runtime/state.json` is readable, names an active slot, and every
    /// slot it names has a readable executable on disk (safe to prune other version directories).
    pub(super) fn raw_state_allows_pruning(&self, raw: Option<&RuntimeInstallState>) -> bool {
        raw.is_some_and(|s| s.active.as_ref().is_some_and(|slot| self.slot_present(slot)) && s.previous.as_ref().is_none_or(|slot| self.slot_present(slot)))
    }

    /// Reads the active/previous runtime slots from `runtime/state.json`, falling back to
    /// detecting an already-installed pinned or legacy runtime directory on disk.
    #[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
    pub fn read_runtime_state_blocking(&self, platform_key: &str) -> RuntimeInstallState {
        let mut state: RuntimeInstallState =
            self.read_raw_runtime_state_blocking().unwrap_or(RuntimeInstallState { schema: 1, active: None, previous: None, applied_pin: None });
        if state.active.as_ref().is_some_and(|s| !self.slot_present(s)) {
            state.active = None;
        }
        if state.previous.as_ref().is_some_and(|s| !self.slot_present(s)) {
            state.previous = None;
        }
        if let (Some(active), Some(previous)) = (&state.active, &state.previous)
            && active.version == previous.version
        {
            state.previous = None;
        }
        if state.active.is_none() && !platform_key.is_empty() {
            if let Some(entry) = self.runtime_platform_entry(platform_key)
                && let Some(exe) = entry["executable"].as_str().filter(|s| !s.is_empty())
            {
                let pinned =
                    RuntimeSlot { version: self.runtime_version().to_owned(), release: self.runtime_release().map(str::to_owned), executable: exe.to_owned() };
                if self.slot_present(&pinned) {
                    state.active = Some(pinned);
                }
            }
            if state.active.is_none()
                && let Ok(entries) = fs::read_dir(self.runtime_root())
            {
                let mut candidates: Vec<RuntimeSlot> = entries
                    .flatten()
                    .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                    .filter_map(|e| {
                        let name = e.file_name().into_string().ok()?;
                        if !is_safe_runtime_version(&name) {
                            return None;
                        }
                        let expected = platform_executable_for(platform_key, &name)?;
                        let slot = RuntimeSlot { version: name.clone(), release: None, executable: expected };
                        if self.slot_present(&slot) {
                            return Some(slot);
                        }
                        if platform_key == "darwin-arm64-metal" {
                            let fallback = RuntimeSlot { version: name, release: None, executable: "llama-server".into() };
                            if self.slot_present(&fallback) {
                                return Some(fallback);
                            }
                        }
                        None
                    })
                    .collect();
                candidates.sort_by(|a, b| build_number_key(&a.version).cmp(&build_number_key(&b.version)));
                state.active = candidates.pop();
            }
            if let (Some(active), Some(previous)) = (&state.active, &state.previous)
                && active.version == previous.version
            {
                state.previous = None;
            }
        }
        state.schema = 1;
        state
    }

    /// Writes `runtime/state.json` durably: write temp file, `sync_all`, atomic rename.
    #[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "runs as a durability-lane job")]
    pub fn write_runtime_state_blocking(&self, state: &RuntimeInstallState) -> std::io::Result<()> {
        let root = self.runtime_root();
        fs::create_dir_all(&root)?;
        let path = self.runtime_state_path();
        let tmp = root.join(format!(".{RUNTIME_STATE_FILE}.tmp.{}.{}", std::process::id(), NEXT_STATE_TMP_ID.fetch_add(1, Ordering::Relaxed)));
        let body = serde_json::to_vec_pretty(state).map_err(std::io::Error::other)?;
        let write_result = (|| -> std::io::Result<()> {
            let mut file = fs::File::create(&tmp)?;
            file.write_all(&body)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp, &path)?;
            #[cfg(unix)]
            if let Ok(dir) = fs::File::open(&root) {
                let _ = dir.sync_all();
            }
            Ok(())
        })();
        if write_result.is_err() {
            let _ = fs::remove_file(&tmp);
        }
        write_result
    }

    /// Recovers or removes leftovers from an interrupted runtime install/update on startup:
    /// restores `.replacing-*` backups if their target version is missing, removes `.staging-*`
    /// and temp state files, clears leftover update archives, and prunes orphaned version dirs.
    #[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
    pub fn recover_runtime_dir_blocking(&self, platform_key: &str) {
        let root = self.runtime_root();
        let Ok(entries) = fs::read_dir(&root) else {
            return;
        };
        let mut replacing = Vec::new();
        let mut staging = Vec::new();
        let mut temp_files = Vec::new();
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let path = entry.path();
            if name.starts_with(".replacing-") {
                replacing.push((name, path));
            } else if name.starts_with(".staging-") {
                staging.push(path);
            } else if name.starts_with(&format!(".{RUNTIME_STATE_FILE}.tmp.")) || name.starts_with(&format!("{RUNTIME_STATE_FILE}.tmp.")) {
                temp_files.push(path);
            }
        }
        // 1. Restore `.replacing-*` backups when the target version directory is missing or broken;
        //    otherwise remove the redundant backup.
        for (name, backup) in replacing {
            if let Some(version) = parse_replacing_version(&name, &backup) {
                let target = self.runtime_dir_for(&version);
                let target_ok = target.is_dir() && dir_has_usable_runtime(&target, platform_key, &version);
                let backup_ok = backup.is_dir() && dir_has_usable_runtime(&backup, platform_key, &version);
                if !target_ok && backup_ok {
                    if target.exists() {
                        let _ = fs::remove_dir_all(&target);
                    }
                    if fs::rename(&backup, &target).is_ok() {
                        continue;
                    }
                }
            }
            let _ = fs::remove_dir_all(&backup);
        }
        // 2. Remove interrupted staging directories and temp state files.
        for dir in staging {
            let _ = fs::remove_dir_all(&dir);
        }
        for file in temp_files {
            let _ = fs::remove_file(&file);
        }
        // 3. Clean stale/orphaned update archives while preserving wanted resumable partial downloads,
        //    and prune orphaned version directories only when `state.json` and every slot it names
        //    are readable and valid.
        let raw_state = self.read_raw_runtime_state_blocking();
        let state = self.read_runtime_state_blocking(platform_key);
        let downloads = root.join(".downloads");
        if self.raw_state_allows_pruning(raw_state.as_ref())
            && let Some(raw) = raw_state.as_ref()
        {
            let keep: HashSet<&str> = raw
                .active
                .as_ref()
                .into_iter()
                .chain(raw.previous.as_ref())
                .chain(state.active.as_ref())
                .chain(state.previous.as_ref())
                .map(|s| s.version.as_str())
                .collect();
            if let Ok(dirs) = fs::read_dir(&root) {
                for entry in dirs.flatten() {
                    if !entry.file_type().is_ok_and(|t| t.is_dir()) {
                        continue;
                    }
                    if let Ok(name) = entry.file_name().into_string()
                        && is_safe_runtime_version(&name)
                        && !keep.contains(name.as_str())
                    {
                        let _ = fs::remove_dir_all(entry.path());
                    }
                }
            }
        }
        if downloads.is_dir() {
            let manifest_pin = self.runtime_version();
            let pinned_names: HashSet<String> = self
                .runtime_platform_entry(platform_key)
                .and_then(|e| e["assets"].as_array().cloned())
                .unwrap_or_default()
                .into_iter()
                .filter_map(|a| a["name"].as_str().map(str::to_owned))
                .flat_map(|name| [format!("{name}.part"), name])
                .collect();
            let pending = self.read_pending_runtime_download_blocking();
            let (wanted_files, keep_pending): (Option<HashSet<String>>, bool) = match state.active.as_ref() {
                None => {
                    let keep_meta = pending.as_ref().is_some_and(|p| p.kind == "pinned_install" && p.candidate.version == manifest_pin);
                    (Some(pinned_names), keep_meta)
                }
                Some(active) => {
                    let pin_migration_needed = !manifest_pin.is_empty()
                        && state.applied_pin.as_deref() != Some(manifest_pin)
                        && is_newer_runtime_version(manifest_pin, &active.version);
                    if let Some(p) = pending.as_ref()
                        && p.candidate.version != active.version
                        && ((p.kind == "pin_migration" && pin_migration_needed && p.candidate.version == manifest_pin)
                            || (p.kind == "user_update" && is_newer_runtime_version(&p.candidate.version, &active.version)))
                    {
                        let names = p.candidate.assets.iter().flat_map(|a| [format!("{}.part", a.name), a.name.clone()]).collect();
                        (Some(names), true)
                    } else if pin_migration_needed {
                        (Some(pinned_names), false)
                    } else {
                        (None, false)
                    }
                }
            };
            match wanted_files {
                None => {
                    let _ = fs::remove_dir_all(&downloads);
                }
                Some(wanted) => {
                    let mut kept_asset_file = false;
                    if let Ok(files) = fs::read_dir(&downloads) {
                        for entry in files.flatten() {
                            let name = entry.file_name().into_string().ok();
                            let keep = match name.as_deref() {
                                Some(RUNTIME_PENDING_DOWNLOAD_FILE) if keep_pending => true,
                                Some(n) if wanted.contains(n) => {
                                    kept_asset_file = true;
                                    true
                                }
                                _ => false,
                            };
                            if !keep {
                                let p = entry.path();
                                let _ = if p.is_dir() { fs::remove_dir_all(&p) } else { fs::remove_file(&p) };
                            }
                        }
                    }
                    if !kept_asset_file {
                        let _ = fs::remove_dir_all(&downloads);
                    }
                }
            }
        }
    }

    /// `{key, executable, backend, downloadBytes, assets}` for this host, or `None`.
    pub fn runtime_platform_entry(&self, key: &str) -> Option<Value> {
        let mut entry = self.manifest["runtime"]["platforms"].get(key)?.clone();
        entry["key"] = json!(key);
        Some(entry)
    }

    /// Directory of the currently active runtime, or the pinned runtime directory if none is installed.
    pub fn active_runtime_directory(&self, key: &str) -> PathBuf {
        self.read_runtime_state_blocking(key).active.map_or_else(|| self.runtime_directory(), |slot| self.runtime_dir_for(&slot.version))
    }

    pub fn runtime_executable(&self, key: &str) -> Option<PathBuf> {
        if let Some(slot) = self.read_runtime_state_blocking(key).active {
            return Some(self.runtime_dir_for(&slot.version).join(slot.executable));
        }
        let entry = self.runtime_platform_entry(key)?;
        Some(self.runtime_directory().join(entry["executable"].as_str()?))
    }

    fn model_entries(&self) -> Vec<Value> {
        let mut all = self.manifest["models"].as_array().cloned().unwrap_or_default();
        all.extend(self.registry.list());
        all
    }

    pub fn model_entry(&self, id: &str) -> Option<Value> {
        self.model_entries().into_iter().find(|e| e["id"] == id)
    }

    pub fn model_path(&self, entry: &Value) -> PathBuf {
        self.model_root().join(entry["filename"].as_str().unwrap_or(""))
    }

    pub fn context_limits<'a>(entry: &'a Value) -> ContextLimits<'a> {
        ContextLimits {
            id: entry["id"].as_str().unwrap_or(""),
            context_window: entry["contextWindow"].as_i64().unwrap_or(0),
            max_context_window: entry["maxContextWindow"].as_i64(),
        }
    }

    fn recommendation(&self, hardware: &Hardware) -> Option<String> {
        let vram = hardware.gpus.first().map_or(0, |g| g.memory_bytes);
        self.manifest["models"]
            .as_array()?
            .iter()
            .filter(|e| e["recommended"] == true)
            .find(|e| vram >= e["minimumVramBytes"].as_i64().unwrap_or(0))
            .and_then(|e| e["id"].as_str().map(str::to_owned))
    }

    #[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
    fn public_model(&self, entry: &Value, hardware: &Hardware) -> Value {
        let id = entry["id"].as_str().unwrap_or("");
        let state = self.state.get(id);
        let weights = self.model_path(entry);
        let size = entry["size"].as_i64().unwrap_or(0);
        let vram = hardware.gpus.first().map_or(0, |g| g.memory_bytes);
        let minimum = entry["minimumVramBytes"].as_i64().unwrap_or(0);
        let mut row = Map::new();
        let mut put = |k: &str, v: Value| {
            row.insert(k.to_owned(), v);
        };
        put("id", json!(id));
        put("name", entry["name"].clone());
        put("description", entry["description"].clone());
        put("sizeBytes", json!(size));
        put("remainingDownloadBytes", json!(size - partial_asset_bytes(&weights, size)));
        put("estimatedVramBytes", entry["estimatedVramBytes"].clone());
        put("minimumVramBytes", entry["minimumVramBytes"].clone());
        if let Ok(Value::Object(ctx)) = local_local_context(entry, &self.data_dir) {
            ctx.into_iter().for_each(|(k, v)| put(&k, v));
        }
        let tools = state.pointer("/capabilities/tools").filter(|v| !v.is_null()).cloned();
        put("supportsFunctionCalling", tools.unwrap_or_else(|| entry.get("supportsFunctionCalling").cloned().unwrap_or(Value::Null)));
        put("supportsReasoning", entry.get("supportsReasoning").cloned().unwrap_or(Value::Null));
        put("supportsImages", json!(false));
        put("supportsReasoningSettings", json!(false));
        put("architecture", entry.get("architecture").cloned().unwrap_or(Value::Null));
        put("compatibility", entry.get("compatibility").cloned().filter(|v| v != "").unwrap_or_else(|| json!("Bundled model")));
        put("revision", entry.get("revision").cloned().unwrap_or(Value::Null));
        if let Value::Object(s) = state {
            s.into_iter().for_each(|(k, v)| put(&k, v));
        }
        put("license", entry["license"].clone());
        put("source", entry["source"].clone());
        put("recommended", json!(self.recommendation(hardware).as_deref() == Some(id)));
        put("compatible", json!(vram >= minimum));
        put("installed", json!(exact_file(&weights, size)));
        put("present", json!(weights.exists()));
        Value::Object(row)
    }

    /// The settings view of the catalog. It reads the weights, partial files, runtime executable,
    /// context settings and free disk space, so it runs as one job on the durability lane.
    pub async fn status(self: &Arc<Self>, platform_key: Option<&str>) -> Result<Value, AssetError> {
        let (this, key) = (self.clone(), platform_key.map(str::to_owned));
        probe(self.lane, move || this.status_blocking(key.as_deref())).await
    }

    fn status_blocking(&self, platform_key: Option<&str>) -> Value {
        let key = platform_key.unwrap_or_else(|| host_platform_key());
        let hardware = self.hardware.status();
        let platform = self.runtime_platform_entry(key);
        let models: Vec<Value> = self.model_entries().iter().map(|e| self.public_model(e, &hardware)).collect();
        let state = self.read_runtime_state_blocking(key);
        let runtime = &self.manifest["runtime"];
        let installed = state.active.is_some();
        let active_version = state.active.as_ref().map(|s| s.version.as_str()).unwrap_or_else(|| self.runtime_version());
        let active_release = state.active.as_ref().and_then(|s| s.release.as_deref()).or_else(|| if !installed { self.runtime_release() } else { None });
        let previous_version = state.previous.as_ref().map(|s| s.version.clone());
        let recommendation = models.iter().find(|m| m["recommended"] == true).cloned().unwrap_or(Value::Null);
        json!({
            "platformSupported": platform.is_some(),
            "available": platform.is_some() && hardware.supported && models.iter().any(|m| m["compatible"] == true),
            "runtime": {
                "installed": installed,
                "version": active_version,
                "pinnedVersion": runtime["version"],
                "appliedPin": state.applied_pin,
                "release": active_release,
                "previousVersion": previous_version,
                "canRevert": state.previous.is_some(),
                "downloadBytes": platform.as_ref().map_or(json!(0), |p| p["downloadBytes"].clone()),
                "source": runtime["source"], "license": runtime["license"],
                "backend": platform.as_ref().map_or(json!(""), |p| p["backend"].clone()),
            },
            "hardware": hardware.to_json(),
            "disk": {"availableBytes": available_bytes(&self.data_dir)},
            "models": models,
            "recommendation": recommendation,
        })
    }

    /// The installed models in the shape the model picker lists.
    pub async fn installed_models(self: &Arc<Self>) -> Result<Vec<Value>, AssetError> {
        let status = self.status(None).await?;
        Ok(status["models"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|m| m["installed"] == true)
            .map(|m| {
                let id = m["id"].as_str().unwrap_or("");
                json!({
                    "id": id, "name": m["name"], "display": m["name"], "description": m["description"],
                    "contextWindow": m["contextWindow"], "maxContextWindow": m["maxContextWindow"],
                    "runtimeContextWindow": m["runtimeContextWindow"],
                    "supportsFunctionCalling": m["supportsFunctionCalling"], "supportsReasoning": m["supportsReasoning"],
                    "mode": "chat",
                    "family": m["architecture"].as_str().map(str::to_owned).unwrap_or_else(|| if id.starts_with("qwen") { "qwen".into() } else { String::new() }),
                    "supportsImages": false, "supportsReasoningSettings": false, "latest": true,
                })
            })
            .collect())
    }
}
