//! Cleanup of preset-managed per-session agent files (single-session delete and startup reconcile).

use std::collections::HashMap;
use std::collections::HashSet;
use std::future::Future;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use mixdog_core_api::domain::common::AbsPath;
use mixdog_store::schema::record::Header;

use crate::agents::Agents;
use crate::files::FileLock;
use crate::files::TextFiles;
use crate::preset::AgentPreset;
use crate::preset::Distribution;
use crate::preset::SessionStorage;

impl AgentPreset {
    /// Per-session on-disk storage layout managed for this preset, if any.
    pub fn session_storage(&self) -> Option<&SessionStorage> {
        match &self.distribution {
            Distribution::Registry { session_storage, .. } => session_storage.as_ref(),
            Distribution::Cli { .. } => None,
        }
    }
}

/// Counts of entries removed during a single-session purge.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PurgeReport {
    pub removed_files: usize,
    pub removed_dirs: usize,
}

/// Counts of entries removed (and presets skipped due to active opens or cross-process locks) during reconcile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReconcileReport {
    pub removed_files: usize,
    pub removed_dirs: usize,
    pub skipped_presets: Vec<String>,
    /// The skipped presets a later pass can still clean: a session was opening, or another process held the storage lock.
    pub busy_presets: Vec<String>,
}

/// Returns `true` only for a strict canonical 36-byte hyphenated UUID (`8-4-4-4-12` ASCII hex).
pub fn is_strict_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (idx, &b) in bytes.iter().enumerate() {
        let ok = if matches!(idx, 8 | 13 | 18 | 23) { b == b'-' } else { b.is_ascii_hexdigit() };
        if !ok {
            return false;
        }
    }
    uuid::Uuid::parse_str(value).is_ok()
}

fn is_single_normal_component(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed != name {
        return false;
    }
    let mut components = Path::new(name).components();
    matches!((components.next(), components.next()), (Some(Component::Normal(_)), None))
}

fn normalize_comparable_path(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) { text.to_ascii_lowercase() } else { text }
}

fn paths_equal(a: &Path, b: &Path) -> bool {
    normalize_comparable_path(a) == normalize_comparable_path(b)
}

fn touches_sign_in(target: &Path, sign_in: &[PathBuf]) -> bool {
    sign_in.iter().any(|place| paths_equal(place, target) || place.starts_with(target) || target.starts_with(place))
}

/// Verifies that neither `home` nor any directory component along a preset-configured storage folder is a symlink
/// or OS reparse point (including Windows junctions). Fails closed if any component is a link or cannot be inspected.
async fn check_no_links_on_storage_paths(files: &dyn TextFiles, home: &AbsPath, storage: &SessionStorage) -> Result<(), String> {
    let mut paths_to_check = Vec::new();
    let mut seen = HashSet::new();
    let mut push_unique = |path: PathBuf| {
        let key = normalize_comparable_path(&path);
        if seen.insert(key) {
            paths_to_check.push(path);
        }
    };

    push_unique(home.as_path().to_path_buf());
    for rel in storage.files.iter().map(|f| f.folder.as_str()).chain(storage.dirs.iter().map(String::as_str)) {
        let mut cur = home.as_path().to_path_buf();
        let mut has_component = false;
        for component in Path::new(rel).components() {
            let Component::Normal(part) = component else {
                return Err(format!("storage folder `{rel}` contains a non-normal path component"));
            };
            has_component = true;
            cur.push(part);
            push_unique(cur.clone());
        }
        if !has_component {
            return Err("storage folder path is empty".to_owned());
        }
    }

    for path in paths_to_check {
        let Some(abs) = AbsPath::new(path.clone()) else {
            return Err(format!("path {} is not absolute", path.display()));
        };
        match files.is_link_or_reparse(abs).await {
            Ok(false) => {}
            Ok(true) => return Err(format!("path {} is a symlink or reparse point", path.display())),
            Err(err) => return Err(format!("could not inspect link metadata for {}: {err}", path.display())),
        }
    }
    Ok(())
}

/// Resolves a preset-configured storage folder and verifies it stays strictly inside `resolved_home` and does not
/// collide with any sign-in file path.
async fn resolved_storage_folder(files: &dyn TextFiles, resolved_home: &AbsPath, sign_in: &[PathBuf], rel: &str) -> Option<AbsPath> {
    let candidate = AbsPath::new(resolved_home.as_path().join(rel))?;
    let resolved = files.resolved(candidate).await.ok()?;
    let folder = resolved.as_path();
    if !folder.starts_with(resolved_home.as_path()) || folder == resolved_home.as_path() {
        return None;
    }
    if sign_in.iter().any(|place| paths_equal(place, folder) || folder.starts_with(place)) {
        return None;
    }
    Some(resolved)
}

#[derive(Clone, Copy)]
enum EntryKind {
    File,
    Dir,
}

async fn remove_guarded(
    files: &dyn TextFiles,
    resolved_home: &AbsPath,
    resolved_folder: &AbsPath,
    sign_in: &[PathBuf],
    candidate: AbsPath,
    kind: EntryKind,
) -> bool {
    if !matches!(files.is_link_or_reparse(candidate.clone()).await, Ok(false)) {
        return false;
    }
    let Ok(resolved_target) = files.resolved(candidate.clone()).await else { return false };
    let target = resolved_target.as_path();
    if !paths_equal(target, candidate.as_path())
        || !target.starts_with(resolved_folder.as_path())
        || !target.starts_with(resolved_home.as_path())
        || target == resolved_folder.as_path()
        || target == resolved_home.as_path()
        || touches_sign_in(target, sign_in)
    {
        return false;
    }
    let (label, result) = match kind {
        EntryKind::File => ("file", files.remove_file(resolved_target.clone()).await),
        EntryKind::Dir => ("folder", files.remove_folder(resolved_target.clone()).await),
    };
    match result {
        Ok(()) => true,
        Err(err) => {
            tracing::warn!("[acp.storage] could not remove agent session {label} {}: {err}", resolved_target.as_path().display());
            false
        }
    }
}

struct CandidateEntry {
    id_lower: String,
    folder: AbsPath,
    path: AbsPath,
}

struct PendingPreset {
    preset_id: String,
    resolved_home: AbsPath,
    sign_in: Vec<PathBuf>,
    _lock: FileLock,
    seq_before: u64,
    live_before: HashSet<String>,
    candidate_files: Vec<CandidateEntry>,
    candidate_dirs: Vec<CandidateEntry>,
}

impl Agents {
    /// Returns the preset and canonical agent session id to remove when `header`'s `acpSession` points at a preset
    /// with managed `session_storage` and a valid UUID session id; `None` when there is nothing to remove.
    pub(crate) fn managed_storage_target(&self, header: &Header) -> Option<(AgentPreset, String)> {
        let (agent_id, stored) = crate::runs::parse_stored_session(header)?;
        if !is_strict_uuid(&stored.session_id) || !is_single_normal_component(&stored.session_id) {
            return None;
        }
        let preset = self.parts.presets.iter().find(|preset| preset.id == agent_id && preset.session_storage().is_some())?;
        Some((preset.clone(), stored.session_id))
    }

    /// Removes the on-disk agent session files named by `header`'s `acpSession` key, if the referenced preset
    /// defines managed `session_storage`. Best-effort: open handles or removal failures are logged and left for
    /// the next pass without failing the delete flow.
    pub async fn purge_stored_session_files(&self, header: &Header) -> PurgeReport {
        let Some((preset, session_id)) = self.managed_storage_target(header) else {
            return PurgeReport::default();
        };
        self.purge_session_files(&preset, &session_id).await
    }

    /// Removes the preset-configured files and subdirectories for a single UUID `session_id` under `preset`'s home.
    pub async fn purge_session_files(&self, preset: &AgentPreset, session_id: &str) -> PurgeReport {
        let mut report = PurgeReport::default();
        if !is_strict_uuid(session_id) || !is_single_normal_component(session_id) {
            return report;
        }
        let Distribution::Registry { sign_in_files, session_storage: Some(storage), .. } = &preset.distribution else {
            return report;
        };
        let files = self.parts.files.as_ref();
        let Some(home) = AbsPath::new(self.home(preset)) else { return report };
        if let Err(why) = check_no_links_on_storage_paths(files, &home, storage).await {
            tracing::warn!("[acp.storage] refusing session storage purge for {}: {why}", preset.id);
            return report;
        }
        let Ok(resolved_home) = files.resolved(home).await else { return report };
        let Some(sign_in) = crate::image::sign_in_places(files, sign_in_files, &resolved_home).await else { return report };

        for file_folder in &storage.files {
            let Some(resolved_folder) = resolved_storage_folder(files, &resolved_home, &sign_in, &file_folder.folder).await else {
                continue;
            };
            for suffix in &file_folder.suffixes {
                let name = format!("{session_id}{suffix}");
                if !is_single_normal_component(&name) {
                    continue;
                }
                let Some(candidate) = AbsPath::new(resolved_folder.as_path().join(&name)) else {
                    continue;
                };
                if remove_guarded(files, &resolved_home, &resolved_folder, &sign_in, candidate, EntryKind::File).await {
                    report.removed_files += 1;
                }
            }
        }

        for dir_rel in &storage.dirs {
            let Some(resolved_folder) = resolved_storage_folder(files, &resolved_home, &sign_in, dir_rel).await else {
                continue;
            };
            let Some(candidate) = AbsPath::new(resolved_folder.as_path().join(session_id)) else {
                continue;
            };
            if remove_guarded(files, &resolved_home, &resolved_folder, &sign_in, candidate, EntryKind::Dir).await {
                report.removed_dirs += 1;
            }
        }

        report
    }

    /// Reconciles preset-managed session storage against the complete set of owned agent session ids returned by
    /// `read_owned` (keyed by preset id) plus every session live in `Agents`.
    ///
    /// Safety invariants:
    /// - Never runs on a shared-home (`mixdog exec`) instance (`shared_home == true`).
    /// - Refuses any preset whose home or configured storage folder path traverses a symlink or reparse point.
    /// - Acquires a non-blocking exclusive OS lock per preset (`try_lock_exclusive`); if any `mixdog exec` run holds
    ///   a shared lock on that preset's home, or locks are unsupported, that preset is skipped cleanly.
    /// - Snapshots `session_open_seq`, `in_flight_opens`, `live_before`, and disk candidates BEFORE reading the
    ///   catalog; after reading the catalog, snapshots `live_after` and verifies `in_flight_opens == 0` and
    ///   `session_open_seq == seq_before`. Any concurrent session open skips removal for that preset.
    /// - A failed or partial `read_owned` returns `Err` and removes nothing.
    pub async fn reconcile_session_storage<F, Fut>(&self, read_owned: F) -> Result<ReconcileReport, String>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<HashMap<String, HashSet<String>>, String>>,
    {
        let mut report = ReconcileReport::default();
        if self.shared_home.load(Ordering::SeqCst) {
            return Ok(report);
        }
        let files = self.parts.files.as_ref();
        let mut pending = Vec::new();

        for preset in &self.parts.presets {
            let Distribution::Registry { sign_in_files, session_storage: Some(storage), .. } = &preset.distribution else {
                continue;
            };
            let Some(home) = AbsPath::new(self.home(preset)) else { continue };
            if let Err(why) = check_no_links_on_storage_paths(files, &home, storage).await {
                tracing::warn!("[acp.storage] refusing session storage reconcile for {}: {why}", preset.id);
                report.skipped_presets.push(preset.id.clone());
                continue;
            }
            let Ok(resolved_home) = files.resolved(home).await else { continue };
            let Some(sign_in) = crate::image::sign_in_places(files, sign_in_files, &resolved_home).await else { continue };

            let Some(lock_path) = self.storage_lock_path(&preset.id) else { continue };
            let file_lock = match files.try_lock_exclusive(lock_path).await {
                Ok(Some(lock)) => lock,
                Ok(None) => {
                    report.busy_presets.push(preset.id.clone());
                    report.skipped_presets.push(preset.id.clone());
                    continue;
                }
                Err(err) => {
                    tracing::warn!("[acp.storage] could not lock session storage for {}: {err}", preset.id);
                    report.skipped_presets.push(preset.id.clone());
                    continue;
                }
            };

            let seq_before = self.session_open_seq.load(Ordering::SeqCst);
            let Some(live_before) = self.live_session_ids_for(&preset.id) else {
                report.busy_presets.push(preset.id.clone());
                report.skipped_presets.push(preset.id.clone());
                continue;
            };

            let mut candidate_files = Vec::new();
            for file_folder in &storage.files {
                let Some(resolved_folder) = resolved_storage_folder(files, &resolved_home, &sign_in, &file_folder.folder).await else {
                    continue;
                };
                let Ok(entries) = files.files(resolved_folder.clone()).await else {
                    continue;
                };
                for name in entries {
                    if !is_single_normal_component(&name) {
                        continue;
                    }
                    let Some(stem) = file_folder.suffixes.iter().find_map(|suffix| name.strip_suffix(suffix.as_str())) else {
                        continue;
                    };
                    if !is_strict_uuid(stem) {
                        continue;
                    }
                    let Some(path) = AbsPath::new(resolved_folder.as_path().join(&name)) else {
                        continue;
                    };
                    candidate_files.push(CandidateEntry { id_lower: stem.to_ascii_lowercase(), folder: resolved_folder.clone(), path });
                }
            }

            let mut candidate_dirs = Vec::new();
            for dir_rel in &storage.dirs {
                let Some(resolved_folder) = resolved_storage_folder(files, &resolved_home, &sign_in, dir_rel).await else {
                    continue;
                };
                let Ok(entries) = files.folders(resolved_folder.clone()).await else {
                    continue;
                };
                for name in entries {
                    if !is_single_normal_component(&name) || !is_strict_uuid(&name) {
                        continue;
                    }
                    let Some(path) = AbsPath::new(resolved_folder.as_path().join(&name)) else {
                        continue;
                    };
                    candidate_dirs.push(CandidateEntry { id_lower: name.to_ascii_lowercase(), folder: resolved_folder.clone(), path });
                }
            }

            if candidate_files.is_empty() && candidate_dirs.is_empty() {
                continue;
            }

            pending.push(PendingPreset {
                preset_id: preset.id.clone(),
                resolved_home,
                sign_in,
                _lock: file_lock,
                seq_before,
                live_before,
                candidate_files,
                candidate_dirs,
            });
        }

        if pending.is_empty() {
            return Ok(report);
        }

        let owned = read_owned().await?;

        for entry in pending {
            let Some(live_after) = self.live_session_ids_for(&entry.preset_id) else {
                report.busy_presets.push(entry.preset_id.clone());
                report.skipped_presets.push(entry.preset_id);
                continue;
            };
            if self.session_open_seq.load(Ordering::SeqCst) != entry.seq_before {
                report.busy_presets.push(entry.preset_id.clone());
                report.skipped_presets.push(entry.preset_id);
                continue;
            }

            let mut protected: HashSet<String> = HashSet::new();
            if let Some(owned_ids) = owned.get(&entry.preset_id) {
                for id in owned_ids {
                    protected.insert(id.to_ascii_lowercase());
                }
            }
            for id in entry.live_before.iter().chain(live_after.iter()) {
                protected.insert(id.to_ascii_lowercase());
            }

            for candidate in entry.candidate_files {
                if protected.contains(&candidate.id_lower) {
                    continue;
                }
                if remove_guarded(files, &entry.resolved_home, &candidate.folder, &entry.sign_in, candidate.path, EntryKind::File).await {
                    report.removed_files += 1;
                }
            }

            for candidate in entry.candidate_dirs {
                if protected.contains(&candidate.id_lower) {
                    continue;
                }
                if remove_guarded(files, &entry.resolved_home, &candidate.folder, &entry.sign_in, candidate.path, EntryKind::Dir).await {
                    report.removed_dirs += 1;
                }
            }
        }

        Ok(report)
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "unit tests operating strictly on tempdir paths")]
mod tests {
    use std::sync::Arc;

    use mixdog_core_api::domain::common::AbsPath;
    use mixdog_core_api::domain::process::ProcessManager;
    use mixdog_store::schema::record::Header;
    use serde_json::json;

    use super::*;
    use crate::agents::AgentsParts;
    use crate::agents::Refusals;
    use crate::agents::Windows;
    use crate::files::FileLock;
    use crate::files::TextFiles;
    use crate::preset::builtin;

    struct NoRefusals;
    #[async_trait::async_trait]
    impl Refusals for NoRefusals {
        async fn read(&self) -> HashMap<String, String> {
            HashMap::new()
        }
        async fn keep(&self, _: HashMap<String, String>) {}
        async fn read_windows(&self) -> Windows {
            HashMap::new()
        }
        async fn keep_windows(&self, _: Windows) {}
    }

    struct TempFsFiles {
        fail_remove: std::sync::Mutex<HashSet<String>>,
    }

    impl TempFsFiles {
        fn new() -> Self {
            Self { fail_remove: std::sync::Mutex::default() }
        }
    }

    #[async_trait::async_trait]
    impl TextFiles for TempFsFiles {
        async fn read(&self, path: AbsPath) -> Result<String, String> {
            std::fs::read_to_string(path.as_path()).map_err(|e| e.to_string())
        }

        async fn resolved(&self, path: AbsPath) -> Result<AbsPath, String> {
            let canonical = std::fs::canonicalize(path.as_path()).map_err(|e| e.to_string())?;
            AbsPath::new(canonical).ok_or_else(|| "not abs".to_owned())
        }

        async fn create(&self, path: AbsPath, text: String) -> Result<(), String> {
            if let Some(parent) = path.as_path().parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(path.as_path(), text).map_err(|e| e.to_string())
        }

        async fn make_folder(&self, path: AbsPath) -> Result<(), String> {
            std::fs::create_dir_all(path.as_path()).map_err(|e| e.to_string())
        }

        async fn remove_folder(&self, path: AbsPath) -> Result<(), String> {
            match std::fs::remove_dir_all(path.as_path()) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                other => other.map_err(|e| e.to_string()),
            }
        }

        async fn folders(&self, path: AbsPath) -> Result<Vec<String>, String> {
            let entries = match std::fs::read_dir(path.as_path()) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
                other => other.map_err(|e| e.to_string())?,
            };
            let mut out = Vec::new();
            for entry in entries {
                let entry = entry.map_err(|e| e.to_string())?;
                if entry.file_type().map_err(|e| e.to_string())?.is_dir() {
                    out.push(entry.file_name().to_string_lossy().into_owned());
                }
            }
            Ok(out)
        }

        async fn files(&self, path: AbsPath) -> Result<Vec<String>, String> {
            let entries = match std::fs::read_dir(path.as_path()) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
                other => other.map_err(|e| e.to_string())?,
            };
            let mut out = Vec::new();
            for entry in entries {
                let entry = entry.map_err(|e| e.to_string())?;
                if entry.file_type().map_err(|e| e.to_string())?.is_file() {
                    out.push(entry.file_name().to_string_lossy().into_owned());
                }
            }
            Ok(out)
        }

        async fn try_lock_exclusive(&self, path: AbsPath) -> Result<Option<FileLock>, String> {
            if let Some(parent) = path.as_path().parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path.as_path()).map_err(|e| e.to_string())?;
            match file.try_lock() {
                Ok(()) => Ok(Some(FileLock::from_file(file))),
                Err(std::fs::TryLockError::WouldBlock) => Ok(None),
                Err(std::fs::TryLockError::Error(e)) => Err(e.to_string()),
            }
        }

        async fn lock_shared(&self, path: AbsPath) -> Result<Option<FileLock>, String> {
            if let Some(parent) = path.as_path().parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            let file = std::fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(path.as_path()).map_err(|e| e.to_string())?;
            file.lock_shared().map_err(|e| e.to_string())?;
            Ok(Some(FileLock::from_file(file)))
        }

        async fn is_link_or_reparse(&self, path: AbsPath) -> Result<bool, String> {
            crate::files::path_is_link_or_reparse(path.as_path()).map_err(|e| e.to_string())
        }

        async fn remove_file(&self, path: AbsPath) -> Result<(), String> {
            if let Some(name) = path.as_path().file_name().and_then(|n| n.to_str())
                && self.fail_remove.lock().unwrap().contains(name)
            {
                return Err("sharing violation: file is open".to_owned());
            }
            match std::fs::remove_file(path.as_path()) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                other => other.map_err(|e| e.to_string()),
            }
        }
    }

    fn test_processes() -> Arc<dyn ProcessManager> {
        Arc::new(mixdog_spawn::LocalProcessManager::new(mixdog_rt::testing::tokens().spawn_io, mixdog_spawn::ProcessConfig::default()))
    }

    fn test_agents(data_dir: &Path, files: Arc<TempFsFiles>) -> Arc<Agents> {
        let presets: Vec<AgentPreset> = builtin().into_iter().filter(|p| p.id == "antigravity").collect();
        Agents::new(AgentsParts {
            refusals: Arc::new(NoRefusals),
            presets,
            processes: test_processes(),
            files,
            fit: crate::mcp::in_process_fit(),
            enabled: Arc::new(|| true),
            changed: Arc::new(|| {}),
            probe_cwd: data_dir.to_path_buf(),
            definitions: data_dir.join("defs"),
            data_dir: data_dir.to_path_buf(),
            temp_dir: data_dir.join("tmp"),
            env: Arc::new(|_| None),
            registry: None,
            mcp_bridge: None,
        })
    }

    fn seed_agent_session(home: &Path, id: &str) {
        let conv = home.join("antigravity-acp").join("conversations");
        let brain = home.join("antigravity-acp").join("brain").join(id);
        std::fs::create_dir_all(&conv).unwrap();
        std::fs::create_dir_all(&brain).unwrap();
        for suffix in [".db", ".db-wal", ".db-shm", ".meta"] {
            std::fs::write(conv.join(format!("{id}{suffix}")), b"data").unwrap();
        }
        std::fs::write(brain.join("artifact.txt"), b"brain").unwrap();
    }

    fn seed_sign_in_and_staging(data_dir: &Path, home: &Path) {
        let agy = home.join("antigravity-acp");
        std::fs::create_dir_all(&agy).unwrap();
        std::fs::write(agy.join("settings.json"), b"{}").unwrap();
        std::fs::write(agy.join("acp_token.json"), b"{\"token\":\"secret\"}").unwrap();
        let staging = data_dir.join("homes").join("antigravity.login-12345");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("staging.tmp"), b"login").unwrap();
    }

    #[test]
    fn strict_uuid_validation_rejects_non_canonical_and_traversal() {
        assert!(is_strict_uuid("11111111-2222-3333-4444-555555555555"));
        assert!(is_strict_uuid("ABCDEF01-2345-6789-ABCD-EF0123456789"));
        assert!(!is_strict_uuid("11111111222233334444555555555555"));
        assert!(!is_strict_uuid("{11111111-2222-3333-4444-555555555555}"));
        assert!(!is_strict_uuid("settings"));
        assert!(!is_strict_uuid("../11111111-2222-3333-4444-555555555555"));
        assert!(!is_strict_uuid("antigravity.login-1234"));
    }

    #[tokio::test]
    async fn purge_removes_named_session_files_and_keeps_other_session_and_tolerates_locked_file() {
        let dir = tempfile::tempdir().unwrap();
        let files = Arc::new(TempFsFiles::new());
        let agents = test_agents(dir.path(), files.clone());
        let home = dir.path().join("homes").join("antigravity");
        let target_id = "11111111-1111-4111-8111-111111111111";
        let other_id = "22222222-2222-4222-8222-222222222222";
        seed_sign_in_and_staging(dir.path(), &home);
        seed_agent_session(&home, target_id);
        seed_agent_session(&home, other_id);
        // Simulate an open handle on the .db-wal file: delete must remove the rest without failing.
        files.fail_remove.lock().unwrap().insert(format!("{target_id}.db-wal"));

        let mut header = Header::new();
        header.insert(crate::runs::SESSION_KEY.to_owned(), json!({ "agent": "antigravity", "sessionId": target_id }));

        let report = agents.purge_stored_session_files(&header).await;
        assert_eq!(report.removed_files, 3);
        assert_eq!(report.removed_dirs, 1);

        let conv = home.join("antigravity-acp").join("conversations");
        let brain = home.join("antigravity-acp").join("brain");
        assert!(!conv.join(format!("{target_id}.db")).exists());
        assert!(!conv.join(format!("{target_id}.db-shm")).exists());
        assert!(!conv.join(format!("{target_id}.meta")).exists());
        assert!(conv.join(format!("{target_id}.db-wal")).exists(), "locked file stays for next pass");
        assert!(!brain.join(target_id).exists());

        for suffix in [".db", ".db-wal", ".db-shm", ".meta"] {
            assert!(conv.join(format!("{other_id}{suffix}")).exists());
        }
        assert!(brain.join(other_id).exists());
        assert!(home.join("antigravity-acp").join("settings.json").exists());
        assert!(home.join("antigravity-acp").join("acp_token.json").exists());
    }

    #[tokio::test]
    async fn reconcile_removes_unowned_keeps_owned_live_signin_non_uuid_and_staging() {
        let dir = tempfile::tempdir().unwrap();
        let files = Arc::new(TempFsFiles::new());
        let agents = test_agents(dir.path(), files);
        let home = dir.path().join("homes").join("antigravity");
        let owned_id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        let live_id = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
        let unowned_id = "cccccccc-cccc-4ccc-8ccc-cccccccccccc";
        seed_sign_in_and_staging(dir.path(), &home);
        seed_agent_session(&home, owned_id);
        seed_agent_session(&home, live_id);
        seed_agent_session(&home, unowned_id);

        let conv = home.join("antigravity-acp").join("conversations");
        let brain = home.join("antigravity-acp").join("brain");
        std::fs::write(conv.join("not-a-uuid.db"), b"keep").unwrap();
        std::fs::write(conv.join(format!("{unowned_id}.txt")), b"keep-unknown-ext").unwrap();
        std::fs::create_dir_all(brain.join("not-a-uuid")).unwrap();

        // Mark `live_id` as an active ephemeral session in `Agents`.
        let open_guard = agents.begin_session_open();
        let _live_guard = open_guard.into_live_ephemeral("antigravity".to_owned(), live_id.to_owned());

        let report = agents
            .reconcile_session_storage(|| async {
                let mut owned = HashMap::new();
                owned.insert("antigravity".to_owned(), HashSet::from([owned_id.to_ascii_uppercase()]));
                Ok(owned)
            })
            .await
            .expect("reconcile succeeds");

        assert_eq!(report.removed_files, 4);
        assert_eq!(report.removed_dirs, 1);
        assert!(report.skipped_presets.is_empty());

        for suffix in [".db", ".db-wal", ".db-shm", ".meta"] {
            assert!(!conv.join(format!("{unowned_id}{suffix}")).exists());
            assert!(conv.join(format!("{owned_id}{suffix}")).exists());
            assert!(conv.join(format!("{live_id}{suffix}")).exists());
        }
        assert!(!brain.join(unowned_id).exists());
        assert!(brain.join(owned_id).exists());
        assert!(brain.join(live_id).exists());
        assert!(conv.join("not-a-uuid.db").exists());
        assert!(conv.join(format!("{unowned_id}.txt")).exists());
        assert!(brain.join("not-a-uuid").exists());
        assert!(home.join("antigravity-acp").join("settings.json").exists());
        assert!(home.join("antigravity-acp").join("acp_token.json").exists());
        assert!(dir.path().join("homes").join("antigravity.login-12345").join("staging.tmp").exists());
    }

    #[tokio::test]
    async fn reconcile_failed_catalog_read_removes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let files = Arc::new(TempFsFiles::new());
        let agents = test_agents(dir.path(), files);
        let home = dir.path().join("homes").join("antigravity");
        let unowned_id = "dddddddd-dddd-4ddd-8ddd-dddddddddddd";
        seed_sign_in_and_staging(dir.path(), &home);
        seed_agent_session(&home, unowned_id);

        let err = agents.reconcile_session_storage(|| async { Err("catalog is damaged".to_owned()) }).await.expect_err("reconcile must fail on catalog error");
        assert!(err.contains("damaged"));

        let conv = home.join("antigravity-acp").join("conversations");
        let brain = home.join("antigravity-acp").join("brain");
        for suffix in [".db", ".db-wal", ".db-shm", ".meta"] {
            assert!(conv.join(format!("{unowned_id}{suffix}")).exists());
        }
        assert!(brain.join(unowned_id).exists());
    }

    #[tokio::test]
    async fn reconcile_skips_when_in_flight_open_or_exec_shared_lock_is_held() {
        let dir = tempfile::tempdir().unwrap();
        let files = Arc::new(TempFsFiles::new());
        let daemon_agents = test_agents(dir.path(), files.clone());
        let exec_agents = test_agents(dir.path(), files);
        let home = dir.path().join("homes").join("antigravity");
        let unowned_id = "eeeeeeee-eeee-4eee-8eee-eeeeeeeeeeee";
        seed_sign_in_and_staging(dir.path(), &home);
        seed_agent_session(&home, unowned_id);

        // 1. In-flight open prevents reconcile from deleting anything.
        let open_guard = daemon_agents.begin_session_open();
        let report = daemon_agents.reconcile_session_storage(|| async { Ok(HashMap::new()) }).await.unwrap();
        assert_eq!(report.removed_files, 0);
        assert_eq!(report.removed_dirs, 0);
        assert_eq!(report.skipped_presets, vec!["antigravity".to_owned()]);
        drop(open_guard);

        // 2. Concurrent exec run holding shared lock prevents daemon reconcile from deleting anything.
        exec_agents.mark_shared_home().await;
        let report = daemon_agents.reconcile_session_storage(|| async { Ok(HashMap::new()) }).await.unwrap();
        assert_eq!(report.removed_files, 0);
        assert_eq!(report.removed_dirs, 0);
        assert_eq!(report.skipped_presets, vec!["antigravity".to_owned()]);

        // 3. Exec instance itself never reconciles even if invoked directly.
        let exec_report = exec_agents.reconcile_session_storage(|| async { Ok(HashMap::new()) }).await.unwrap();
        assert_eq!(exec_report.removed_files, 0);
        assert_eq!(exec_report.removed_dirs, 0);

        // 4. Once exec releases its shared locks on shutdown, daemon reconcile cleans the unowned entry.
        exec_agents.shutdown().await;
        let report = daemon_agents.reconcile_session_storage(|| async { Ok(HashMap::new()) }).await.unwrap();
        assert_eq!(report.removed_files, 4);
        assert_eq!(report.removed_dirs, 1);
    }

    #[tokio::test]
    async fn containment_guard_refuses_paths_escaping_home_or_touching_signin() {
        struct RedirectingFiles {
            inner: TempFsFiles,
            redirects: HashMap<PathBuf, PathBuf>,
        }

        #[async_trait::async_trait]
        impl TextFiles for RedirectingFiles {
            async fn read(&self, path: AbsPath) -> Result<String, String> {
                self.inner.read(path).await
            }
            async fn resolved(&self, path: AbsPath) -> Result<AbsPath, String> {
                if let Some(target) = self.redirects.get(path.as_path()) {
                    return AbsPath::new(target.clone()).ok_or_else(|| "not abs".to_owned());
                }
                self.inner.resolved(path).await
            }
            async fn create(&self, path: AbsPath, text: String) -> Result<(), String> {
                self.inner.create(path, text).await
            }
            async fn remove_folder(&self, path: AbsPath) -> Result<(), String> {
                self.inner.remove_folder(path).await
            }
            async fn folders(&self, path: AbsPath) -> Result<Vec<String>, String> {
                self.inner.folders(path).await
            }
            async fn files(&self, path: AbsPath) -> Result<Vec<String>, String> {
                self.inner.files(path).await
            }
            async fn try_lock_exclusive(&self, path: AbsPath) -> Result<Option<FileLock>, String> {
                self.inner.try_lock_exclusive(path).await
            }
            async fn lock_shared(&self, path: AbsPath) -> Result<Option<FileLock>, String> {
                self.inner.lock_shared(path).await
            }
            async fn is_link_or_reparse(&self, path: AbsPath) -> Result<bool, String> {
                self.inner.is_link_or_reparse(path).await
            }
            async fn remove_file(&self, path: AbsPath) -> Result<(), String> {
                self.inner.remove_file(path).await
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("acp");
        let outside = dir.path().join("outside-secret.db");
        std::fs::write(&outside, b"do-not-delete").unwrap();
        let home = data_dir.join("homes").join("antigravity");
        let escaped_id = "ffffffff-ffff-4fff-8fff-ffffffffffff";
        seed_sign_in_and_staging(&data_dir, &home);
        seed_agent_session(&home, escaped_id);

        let canonical_home = std::fs::canonicalize(&home).unwrap();
        let canonical_outside = std::fs::canonicalize(&outside).unwrap();
        let canonical_signin = std::fs::canonicalize(home.join("antigravity-acp").join("settings.json")).unwrap();
        let canonical_agy_dir = std::fs::canonicalize(home.join("antigravity-acp")).unwrap();

        let mut redirects = HashMap::new();
        redirects.insert(canonical_home.join("antigravity-acp").join("conversations").join(format!("{escaped_id}.db")), canonical_outside.clone());
        redirects.insert(canonical_home.join("antigravity-acp").join("conversations").join(format!("{escaped_id}.meta")), canonical_signin.clone());
        redirects.insert(canonical_home.join("antigravity-acp").join("brain").join(escaped_id), canonical_agy_dir);

        let files: Arc<dyn TextFiles> = Arc::new(RedirectingFiles { inner: TempFsFiles::new(), redirects });
        let presets: Vec<AgentPreset> = builtin().into_iter().filter(|p| p.id == "antigravity").collect();
        let agents = Agents::new(AgentsParts {
            refusals: Arc::new(NoRefusals),
            presets,
            processes: test_processes(),
            files,
            fit: crate::mcp::in_process_fit(),
            enabled: Arc::new(|| true),
            changed: Arc::new(|| {}),
            probe_cwd: data_dir.clone(),
            definitions: data_dir.join("defs"),
            data_dir: data_dir.clone(),
            temp_dir: data_dir.join("tmp"),
            env: Arc::new(|_| None),
            registry: None,
            mcp_bridge: None,
        });

        let report = agents.reconcile_session_storage(|| async { Ok(HashMap::new()) }).await.unwrap();
        // Only the two non-redirected files (.db-wal and .db-shm) are removed; redirected targets are untouched.
        assert_eq!(report.removed_files, 2);
        assert_eq!(report.removed_dirs, 0);
        assert!(outside.exists(), "escaped symlink target outside home must not be deleted");
        assert!(home.join("antigravity-acp").join("settings.json").exists(), "sign-in file must not be deleted");
        assert!(home.join("antigravity-acp").join("acp_token.json").exists(), "sign-in token must not be deleted");
    }

    fn link_folder(link: &Path, target: &Path) {
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(target).output().expect("mklink");
            assert!(made.status.success(), "creating junction failed: {made:?}");
        }
        #[cfg(not(windows))]
        std::os::unix::fs::symlink(target, link).expect("creating symlink");
    }

    #[tokio::test]
    async fn refuses_real_link_or_junction_on_home_or_storage_folders() {
        let target_id = "11111111-2222-4333-8444-555555555555";
        let mut header = Header::new();
        header.insert(crate::runs::SESSION_KEY.to_owned(), json!({ "agent": "antigravity", "sessionId": target_id }));

        // Case 1: home itself (`homes/antigravity`) is a junction/symlink to an external agy home.
        {
            let dir = tempfile::tempdir().unwrap();
            let data_dir = dir.path().join("acp");
            let external_home = dir.path().join("external-user-home");
            seed_agent_session(&external_home, target_id);
            let homes = data_dir.join("homes");
            std::fs::create_dir_all(&homes).unwrap();
            link_folder(&homes.join("antigravity"), &external_home);

            let agents = test_agents(&data_dir, Arc::new(TempFsFiles::new()));
            let purge = agents.purge_stored_session_files(&header).await;
            assert_eq!(purge, PurgeReport::default());
            let reconcile = agents.reconcile_session_storage(|| async { Ok(HashMap::new()) }).await.unwrap();
            assert_eq!(reconcile.removed_files, 0);
            assert_eq!(reconcile.removed_dirs, 0);
            assert_eq!(reconcile.skipped_presets, vec!["antigravity".to_owned()]);
            assert!(external_home.join("antigravity-acp/conversations").join(format!("{target_id}.db")).exists());
            assert!(external_home.join("antigravity-acp/brain").join(target_id).exists());
        }

        // Case 2: `home/antigravity-acp` is a junction/symlink to an external folder.
        {
            let dir = tempfile::tempdir().unwrap();
            let data_dir = dir.path().join("acp");
            let external_home = dir.path().join("external-user-home");
            seed_agent_session(&external_home, target_id);
            let home = data_dir.join("homes").join("antigravity");
            std::fs::create_dir_all(&home).unwrap();
            link_folder(&home.join("antigravity-acp"), &external_home.join("antigravity-acp"));

            let agents = test_agents(&data_dir, Arc::new(TempFsFiles::new()));
            let purge = agents.purge_stored_session_files(&header).await;
            assert_eq!(purge, PurgeReport::default());
            let reconcile = agents.reconcile_session_storage(|| async { Ok(HashMap::new()) }).await.unwrap();
            assert_eq!(reconcile.removed_files, 0);
            assert_eq!(reconcile.removed_dirs, 0);
            assert_eq!(reconcile.skipped_presets, vec!["antigravity".to_owned()]);
            assert!(external_home.join("antigravity-acp").join("conversations").join(format!("{target_id}.db")).exists());
            assert!(external_home.join("antigravity-acp").join("brain").join(target_id).exists());
        }

        // Case 3: `conversations` is a junction/symlink while `brain` is a real directory under home:
        // must refuse the whole preset and delete nothing from either `conversations` target or `brain`.
        {
            let dir = tempfile::tempdir().unwrap();
            let data_dir = dir.path().join("acp");
            let external_conv = dir.path().join("external-conversations");
            std::fs::create_dir_all(&external_conv).unwrap();
            for suffix in [".db", ".db-wal", ".db-shm", ".meta"] {
                std::fs::write(external_conv.join(format!("{target_id}{suffix}")), b"external").unwrap();
            }
            let home = data_dir.join("homes").join("antigravity");
            let real_brain = home.join("antigravity-acp").join("brain").join(target_id);
            std::fs::create_dir_all(&real_brain).unwrap();
            std::fs::write(real_brain.join("note.txt"), b"keep").unwrap();
            link_folder(&home.join("antigravity-acp").join("conversations"), &external_conv);

            let agents = test_agents(&data_dir, Arc::new(TempFsFiles::new()));
            let purge = agents.purge_stored_session_files(&header).await;
            assert_eq!(purge, PurgeReport::default());
            let reconcile = agents.reconcile_session_storage(|| async { Ok(HashMap::new()) }).await.unwrap();
            assert_eq!(reconcile.removed_files, 0);
            assert_eq!(reconcile.removed_dirs, 0);
            assert_eq!(reconcile.skipped_presets, vec!["antigravity".to_owned()]);
            assert!(external_conv.join(format!("{target_id}.db")).exists());
            assert!(real_brain.exists());
        }

        // Case 4: `brain` is a junction/symlink while `conversations` is a real directory under home:
        // must refuse the whole preset and delete nothing from either `brain` target or `conversations`.
        {
            let dir = tempfile::tempdir().unwrap();
            let data_dir = dir.path().join("acp");
            let external_brain = dir.path().join("external-brain");
            std::fs::create_dir_all(external_brain.join(target_id)).unwrap();
            std::fs::write(external_brain.join(target_id).join("note.txt"), b"external").unwrap();
            let home = data_dir.join("homes").join("antigravity");
            let real_conv = home.join("antigravity-acp").join("conversations");
            std::fs::create_dir_all(&real_conv).unwrap();
            for suffix in [".db", ".db-wal", ".db-shm", ".meta"] {
                std::fs::write(real_conv.join(format!("{target_id}{suffix}")), b"keep").unwrap();
            }
            link_folder(&home.join("antigravity-acp").join("brain"), &external_brain);

            let agents = test_agents(&data_dir, Arc::new(TempFsFiles::new()));
            let purge = agents.purge_stored_session_files(&header).await;
            assert_eq!(purge, PurgeReport::default());
            let reconcile = agents.reconcile_session_storage(|| async { Ok(HashMap::new()) }).await.unwrap();
            assert_eq!(reconcile.removed_files, 0);
            assert_eq!(reconcile.removed_dirs, 0);
            assert_eq!(reconcile.skipped_presets, vec!["antigravity".to_owned()]);
            assert!(external_brain.join(target_id).exists());
            assert!(real_conv.join(format!("{target_id}.db")).exists());
        }
    }

    #[tokio::test]
    async fn reconcile_skips_when_open_starts_and_finishes_during_pass() {
        let dir = tempfile::tempdir().unwrap();
        let files = Arc::new(TempFsFiles::new());
        let agents = test_agents(dir.path(), files);
        let home = dir.path().join("homes").join("antigravity");
        let raced_id = "99999999-9999-4999-8999-999999999999";
        seed_sign_in_and_staging(dir.path(), &home);
        seed_agent_session(&home, raced_id);

        let agents_during = agents.clone();
        let report = agents
            .reconcile_session_storage(move || async move {
                // Start AND finish an open while the catalog read is in flight: `in_flight_opens` returns to 0
                // and `live_before`/`live_after` are both empty, so only the `session_open_seq` re-check guards removal.
                let guard = agents_during.begin_session_open();
                drop(guard);
                Ok(HashMap::new())
            })
            .await
            .expect("reconcile completes cleanly");

        assert_eq!(report.removed_files, 0);
        assert_eq!(report.removed_dirs, 0);
        assert_eq!(report.skipped_presets, vec!["antigravity".to_owned()]);

        let conv = home.join("antigravity-acp").join("conversations");
        let brain = home.join("antigravity-acp").join("brain");
        for suffix in [".db", ".db-wal", ".db-shm", ".meta"] {
            assert!(conv.join(format!("{raced_id}{suffix}")).exists());
        }
        assert!(brain.join(raced_id).exists());
    }

    #[tokio::test]
    async fn reconcile_refuses_when_files_implementation_has_no_real_locks() {
        struct NoLockFiles(TempFsFiles);

        #[async_trait::async_trait]
        impl TextFiles for NoLockFiles {
            async fn read(&self, path: AbsPath) -> Result<String, String> {
                self.0.read(path).await
            }
            async fn resolved(&self, path: AbsPath) -> Result<AbsPath, String> {
                self.0.resolved(path).await
            }
            async fn create(&self, path: AbsPath, text: String) -> Result<(), String> {
                self.0.create(path, text).await
            }
            async fn remove_folder(&self, path: AbsPath) -> Result<(), String> {
                self.0.remove_folder(path).await
            }
            async fn folders(&self, path: AbsPath) -> Result<Vec<String>, String> {
                self.0.folders(path).await
            }
            async fn files(&self, path: AbsPath) -> Result<Vec<String>, String> {
                self.0.files(path).await
            }
            async fn is_link_or_reparse(&self, path: AbsPath) -> Result<bool, String> {
                self.0.is_link_or_reparse(path).await
            }
            async fn remove_file(&self, path: AbsPath) -> Result<(), String> {
                self.0.remove_file(path).await
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("homes").join("antigravity");
        let unowned_id = "88888888-8888-4888-8888-888888888888";
        seed_sign_in_and_staging(dir.path(), &home);
        seed_agent_session(&home, unowned_id);

        let files: Arc<dyn TextFiles> = Arc::new(NoLockFiles(TempFsFiles::new()));
        let presets: Vec<AgentPreset> = builtin().into_iter().filter(|p| p.id == "antigravity").collect();
        let agents = Agents::new(AgentsParts {
            refusals: Arc::new(NoRefusals),
            presets,
            processes: test_processes(),
            files,
            fit: crate::mcp::in_process_fit(),
            enabled: Arc::new(|| true),
            changed: Arc::new(|| {}),
            probe_cwd: dir.path().to_path_buf(),
            definitions: dir.path().join("defs"),
            data_dir: dir.path().to_path_buf(),
            temp_dir: dir.path().join("tmp"),
            env: Arc::new(|_| None),
            registry: None,
            mcp_bridge: None,
        });

        let report = agents.reconcile_session_storage(|| async { Ok(HashMap::new()) }).await.unwrap();
        assert_eq!(report.removed_files, 0);
        assert_eq!(report.removed_dirs, 0);
        assert_eq!(report.skipped_presets, vec!["antigravity".to_owned()]);
        assert!(home.join("antigravity-acp/conversations").join(format!("{unowned_id}.db")).exists());
        assert!(home.join("antigravity-acp/brain").join(unowned_id).exists());
    }

    #[tokio::test]
    async fn purge_skips_exit_wait_when_preset_has_no_managed_storage() {
        use mixdog_core_api::ids::ThreadId;
        use mixdog_core_session::session::purge::SessionAgentProcesses;

        let dir = tempfile::tempdir().unwrap();
        let presets = builtin();
        let unmanaged = presets.iter().find(|p| p.session_storage().is_none()).expect("builtin preset without managed storage").id.clone();
        let agents = Agents::new(AgentsParts {
            refusals: Arc::new(NoRefusals),
            presets,
            processes: test_processes(),
            files: Arc::new(TempFsFiles::new()),
            fit: crate::mcp::in_process_fit(),
            enabled: Arc::new(|| true),
            changed: Arc::new(|| {}),
            probe_cwd: dir.path().to_path_buf(),
            definitions: dir.path().join("defs"),
            data_dir: dir.path().to_path_buf(),
            temp_dir: dir.path().join("tmp"),
            env: Arc::new(|_| None),
            registry: None,
            mcp_bridge: None,
        });

        let thread = ThreadId::from("sess_unmanaged");
        let (_exit_token, awaiting_exit) = agents.test_hold_exiting_own(&thread);
        let mut header = Header::new();
        header.insert(crate::runs::SESSION_KEY.to_owned(), json!({ "agent": unmanaged, "sessionId": "11111111-1111-4111-8111-111111111111" }));

        let mut fut = SessionAgentProcesses::purge_session_storage(&*agents, thread.as_str(), &header);
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(matches!(fut.as_mut().poll(&mut cx), std::task::Poll::Ready(())), "must not wait for process exit when preset has no managed storage");
        assert!(!awaiting_exit.is_cancelled(), "release_and_await must not be entered");
    }
}
