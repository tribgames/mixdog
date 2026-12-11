//! The merged hooks configuration for a working directory: every hooks file in scope (user
//! data, project, plugins) parsed once per file-stamp set, standard events merged, legacy rules
//! collected, and the parse problems recorded (Node `config-loader.mjs`).

use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;
use serde_json::Value;
use sha2::Digest;
use sha2::Sha256;

use super::rules::normalize_rules;
use crate::connector_merges;
use crate::connector_merges::Merges;
use crate::hooks::HookConfigEntry;
use crate::hooks::HookEvents;
use crate::hooks::HookSources;
use crate::hooks::SourceType;
use crate::hooks::collect_trusted_projects_bytes;
use crate::hooks::config_entries;
use crate::hooks::config_report;
use crate::hooks::merge_events;
use crate::hooks::parse_standard;
use crate::hooks::read_trusted_projects;
use crate::plugins::RegisteredPlugin;
use crate::plugins::parse_registered_plugins;
use crate::plugins::read_registry;

#[derive(Default)]
pub struct HookConfig {
    /// The file stamps this was parsed from; empty when it must not be reused.
    pub key: String,
    pub standard: bool,
    pub disabled: bool,
    pub events: HookEvents,
    pub legacy_rules: Vec<Value>,
    /// `(file, problem)` in words that quote nothing of the file, reported once when the configuration is (re)parsed: a
    /// status or a `hook:error` shown outside the hook bus never carries the file's text, a credential in it included.
    pub problems: Vec<(PathBuf, FileProblem)>,
    /// The rules the rules file itself holds (its `toolBefore` list), used when no hooks file
    /// supplied legacy rules.
    pub fallback_rules: Vec<Value>,
    /// Why every connector tool call is denied: a hooks file reached through a link is in scope while the connector merge
    /// record does not read, so a rule of it naming a merged-away server cannot be judged.
    pub connectors_denied: Option<String>,
}

/// What became of a hooks file in scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileProblem {
    /// Nothing of the file was read.
    Unread(String),
    /// The file was read and part of it left out.
    Partial(String),
}

impl HookConfig {
    fn unread(&mut self, path: &Path, unreadable: Unreadable) {
        let shown = match unreadable {
            Unreadable::Damaged(damage) => damage.shown,
            Unreadable::Io(error) => format!("could not be read: {error}"),
        };
        self.problems.push((path.to_path_buf(), FileProblem::Unread(shown)));
    }

    fn partial(&mut self, path: &Path, shown: String) {
        self.problems.push((path.to_path_buf(), FileProblem::Partial(shown)));
    }

    /// The `hook:error` payload of each problem, in the problem's own words.
    pub fn problem_errors(&self) -> Vec<Value> {
        self.problems
            .iter()
            .map(|(file, problem)| {
                let (FileProblem::Unread(shown) | FileProblem::Partial(shown)) = problem;
                serde_json::json!({ "error": format!("failed to parse hooks file {}: {shown}", file.display()) })
            })
            .collect()
    }
}

pub struct Loaded {
    pub config: Arc<HookConfig>,
    /// The working directory exists (otherwise commands run in the process directory).
    pub project_exists: bool,
    /// Parsed now rather than served from the previous load.
    pub fresh: bool,
}

/// Files modified within this window of `SystemTime::now()` (or with a missing/future mtime)
/// include a SHA-256 content digest in their stamp so rapid or coarse-mtime same-length edits
/// cannot collide with a cached `(len, mtime)` pair.
const RACY_WINDOW: Duration = Duration::from_secs(2);

fn is_racy(modified: Option<SystemTime>, now: SystemTime) -> bool {
    match modified.and_then(|mtime| now.duration_since(mtime).ok()) {
        Some(age) => age <= RACY_WINDOW,
        None => true,
    }
}

fn sha256_bytes(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn hex_digest(digest: &[u8; 32]) -> String {
    use std::fmt::Write as _;

    let mut out = String::with_capacity(64);
    for byte in digest {
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// A file's size and mtime (plus content digest inside the racy-clean window), `None` without a
/// file; `Err` when it cannot be stat'ed.
pub(crate) fn stamp(path: &Path) -> Result<Option<String>, ()> {
    match read_file_stamp_and_bytes(path).0 {
        FileStamp::Present { len, modified_nanos, digest: Some(digest) } => Ok(Some(format!("{len}:{modified_nanos}:{}", hex_digest(&digest)))),
        FileStamp::Present { len, modified_nanos, digest: None } => Ok(Some(format!("{len}:{modified_nanos}"))),
        FileStamp::Missing => Ok(None),
        FileStamp::Error => Err(()),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FileStamp {
    Missing,
    Present { len: u64, modified_nanos: u128, digest: Option<[u8; 32]> },
    Error,
}

impl FileStamp {
    fn matches(self, other: Self) -> bool {
        !matches!(self, Self::Error) && self == other
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ContentStamp {
    Missing,
    Present([u8; 32]),
    Error,
}

impl ContentStamp {
    fn matches(self, other: Self) -> bool {
        !matches!(self, Self::Error) && self == other
    }
}

fn read_content_stamp(path: &Path) -> (ContentStamp, Option<Vec<u8>>) {
    match mixdog_statefile::read_content(path) {
        Ok(Some(bytes)) => (ContentStamp::Present(sha256_bytes(&bytes)), Some(bytes)),
        Ok(None) => (ContentStamp::Missing, None),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => (ContentStamp::Missing, None),
        Err(_) => (ContentStamp::Error, None),
    }
}

#[allow(clippy::disallowed_methods, reason = "runs on the dedicated hooks I/O pool or maintenance lane")]
fn read_file_stamp_and_bytes(path: &Path) -> (FileStamp, Option<Vec<u8>>) {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let modified = meta.modified().ok();
            let modified_nanos = modified.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
            if is_racy(modified, SystemTime::now()) {
                match mixdog_statefile::read_content(path) {
                    Ok(Some(bytes)) => {
                        let digest = sha256_bytes(&bytes);
                        (FileStamp::Present { len: bytes.len() as u64, modified_nanos, digest: Some(digest) }, Some(bytes))
                    }
                    Ok(None) => (FileStamp::Missing, None),
                    Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => (FileStamp::Missing, None),
                    Err(_) => (FileStamp::Error, None),
                }
            } else {
                (FileStamp::Present { len: meta.len(), modified_nanos, digest: None }, None)
            }
        }
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => (FileStamp::Missing, None),
        Err(_) => (FileStamp::Error, None),
    }
}

#[allow(clippy::disallowed_methods, reason = "runs on the dedicated hooks I/O pool or maintenance lane")]
fn file_present_or_error(path: &Path) -> bool {
    match std::fs::metadata(path) {
        Ok(_) => true,
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => false,
        Err(_) => true,
    }
}

#[allow(clippy::disallowed_methods, reason = "runs on the dedicated hooks I/O pool or maintenance lane")]
fn path_exists(path: &Path) -> bool {
    path.exists()
}

#[allow(clippy::disallowed_methods, reason = "runs on the dedicated hooks I/O pool")]
fn link_below_fast(base: &Path, path: &Path) -> Option<PathBuf> {
    let mut at = base.to_path_buf();
    for part in path.strip_prefix(base).ok()?.components() {
        at.push(part);
        match std::fs::symlink_metadata(&at) {
            Ok(meta) if meta.file_type().is_symlink() => return Some(at),
            Ok(_) => {}
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => return None,
            Err(_) => return Some(at),
        }
    }
    None
}

fn read_merges_fast(path: &Path) -> Merges {
    match mixdog_statefile::read_content(path) {
        Ok(None) => Merges::Groups(Vec::new()),
        Ok(Some(bytes)) => {
            if mixdog_statefile::holds_no_data(&bytes) {
                return Merges::Unreadable;
            }
            match mixdog_statefile::parse_json_text(&bytes) {
                Ok(document) => connector_merges::groups_of(&document).map_or(Merges::Unreadable, Merges::Groups),
                Err(_) => Merges::Unreadable,
            }
        }
        Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => Merges::Groups(Vec::new()),
        Err(_) => Merges::Unreadable,
    }
}

/// Signals that the damaged state file at this path needs atomic `.bak` quarantine/recovery on the maintenance lane.
#[derive(Debug)]
pub(crate) struct NeedsRecovery(PathBuf);

struct CachedTrusted {
    config_stamp: ContentStamp,
    settings_stamp: ContentStamp,
    projects: Arc<HashSet<String>>,
}

struct CachedRegistry {
    stamp: FileStamp,
    entries: Arc<Vec<RegisteredPlugin>>,
}

/// Content-hashed cache for security-sensitive `config.json` / `settings.json` and racy-safe
/// metadata-fingerprinted cache for `plugins/registry.json` so unchanged files skip JSON parsing.
#[derive(Default)]
pub(crate) struct SourceCache {
    trusted: Option<CachedTrusted>,
    registry: Option<CachedRegistry>,
    #[cfg(test)]
    pub(crate) source_parses: usize,
}

impl SourceCache {
    pub(crate) fn clear_registry(&mut self) {
        self.registry = None;
    }

    fn trusted_projects(&mut self, data_dir: &Path) -> Arc<HashSet<String>> {
        let (config_stamp, config_bytes) = read_content_stamp(&data_dir.join("config.json"));
        let (settings_stamp, settings_bytes) = read_content_stamp(&data_dir.join("settings.json"));
        if let Some(cached) = &self.trusted
            && cached.config_stamp.matches(config_stamp)
            && cached.settings_stamp.matches(settings_stamp)
        {
            return Arc::clone(&cached.projects);
        }
        #[cfg(test)]
        {
            self.source_parses += 1;
        }
        let mut projects = HashSet::new();
        for bytes in [config_bytes.as_deref(), settings_bytes.as_deref()].into_iter().flatten() {
            collect_trusted_projects_bytes(bytes, &mut projects);
        }
        let projects = Arc::new(projects);
        if !matches!(config_stamp, ContentStamp::Error) && !matches!(settings_stamp, ContentStamp::Error) {
            self.trusted = Some(CachedTrusted { config_stamp, settings_stamp, projects: Arc::clone(&projects) });
        } else {
            self.trusted = None;
        }
        projects
    }

    fn plugins(&mut self, data_dir: &Path) -> Result<Vec<RegisteredPlugin>, NeedsRecovery> {
        let reg_path = data_dir.join("plugins").join("registry.json");
        let (reg_stamp, prefetched_bytes) = read_file_stamp_and_bytes(&reg_path);
        if let Some(cached) = &self.registry
            && cached.stamp.matches(reg_stamp)
        {
            return Ok(cached.entries.iter().filter(|plugin| path_exists(&plugin.root)).cloned().collect());
        }
        #[cfg(test)]
        {
            self.source_parses += 1;
        }
        if matches!(reg_stamp, FileStamp::Missing) {
            self.registry = Some(CachedRegistry { stamp: reg_stamp, entries: Arc::new(Vec::new()) });
            return Ok(Vec::new());
        }
        let bytes = match prefetched_bytes {
            Some(bytes) => bytes,
            None => match mixdog_statefile::read_content(&reg_path) {
                Ok(Some(bytes)) => bytes,
                Ok(None) => {
                    self.registry = Some(CachedRegistry { stamp: FileStamp::Missing, entries: Arc::new(Vec::new()) });
                    return Ok(Vec::new());
                }
                Err(_) => {
                    self.registry = None;
                    return Ok(Vec::new());
                }
            },
        };
        if mixdog_statefile::holds_no_data(&bytes) {
            self.registry = None;
            return Err(NeedsRecovery(reg_path));
        }
        let Ok(parsed) = mixdog_statefile::parse_json_text(&bytes) else {
            self.registry = None;
            return Err(NeedsRecovery(reg_path));
        };
        let Some(list) = parsed.get("plugins").and_then(Value::as_array) else {
            self.registry = None;
            return Err(NeedsRecovery(reg_path));
        };
        let entries = Arc::new(parse_registered_plugins(list));
        if !matches!(reg_stamp, FileStamp::Error) {
            self.registry = Some(CachedRegistry { stamp: reg_stamp, entries: Arc::clone(&entries) });
        } else {
            self.registry = None;
        }
        Ok(entries.iter().filter(|plugin| path_exists(&plugin.root)).cloned().collect())
    }
}

pub(crate) enum FastLoad {
    Ready(Loaded),
    /// The damaged file a load must restore from its `.bak` first.
    NeedsRecovery(PathBuf),
}

fn cache_key(entries: &[HookConfigEntry]) -> (String, bool) {
    let mut cacheable = true;
    let parts: Vec<String> = entries
        .iter()
        .map(|e| {
            let stamp = stamp(&e.path).unwrap_or_else(|()| {
                cacheable = false;
                Some("error".to_owned())
            });
            format!("{}|{}|{:?}|{:?}|{:?}|{}", e.path.display(), stamp.unwrap_or_default(), e.source_type, e.plugin_root, e.plugin_data, e.untrusted)
        })
        .collect();
    (parts.join("\n"), cacheable)
}

/// Why a hooks file gave no document.
pub enum Unreadable {
    /// Damaged (empty, NUL-filled or not JSON): reported once, holds no hooks.
    Damaged(Damage),
    /// A real I/O error: the load is not cached, so it is retried.
    Io(String),
}

/// A damaged hooks file, in words that quote none of its text.
pub struct Damage {
    pub shown: String,
}

fn parse_document_bytes(content: &[u8]) -> Result<Value, Damage> {
    if mixdog_statefile::holds_no_data(content) {
        Err(Damage { shown: "the file holds no data (empty or NUL-filled)".to_owned() })
    } else {
        mixdog_statefile::parse_json_text(content).map_err(|_| Damage {
            shown: mixdog_statefile::json_text_damage(content).map_or_else(|| "not valid JSON".to_owned(), |damage| format!("not valid JSON: {damage}")),
        })
    }
}

/// A hooks file's document (`readHookDocument`): `Ok(None)` when it is missing. A damaged rules
/// file (`restore`) goes through `readJsonStateSync` with `keepWithoutBackup`: a valid `.bak` is
/// restored and read, the damaged bytes kept aside as `<file>.corrupt-<ts>`; without one the
/// file stays in place. Hooks files the user or a plugin owns are never moved or locked.
pub fn read_document(lane: &InLane<MaintenanceIo>, path: &Path, restore: bool) -> Result<Option<Value>, Unreadable> {
    let content = match mixdog_statefile::read_content(path) {
        Ok(Some(content)) => content,
        Ok(None) => return Ok(None),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotADirectory) => return Ok(None),
        Err(e) => return Err(Unreadable::Io(e.to_string())),
    };
    let damage = match parse_document_bytes(&content) {
        Ok(value) => return Ok(Some(value)),
        Err(damage) => damage,
    };
    if restore {
        let opts = mixdog_statefile::Opts { keep_without_backup: true, ..mixdog_statefile::Opts::default() };
        match mixdog_statefile::read_json(lane, path, None, &opts) {
            Ok(Some(value)) => return Ok(Some(value)),
            Ok(None) => {}
            Err(e) => return Err(Unreadable::Io(e.to_string())),
        }
    }
    Err(Unreadable::Damaged(damage))
}

fn backup_path(path: &Path) -> PathBuf {
    let mut backup = path.as_os_str().to_owned();
    backup.push(".bak");
    PathBuf::from(backup)
}

fn read_document_fast(path: &Path, restore: bool) -> Result<Result<Option<Value>, Unreadable>, NeedsRecovery> {
    let content = match mixdog_statefile::read_content(path) {
        Ok(Some(content)) => content,
        Ok(None) => return Ok(Ok(None)),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotADirectory) => return Ok(Ok(None)),
        Err(e) => return Ok(Err(Unreadable::Io(e.to_string()))),
    };
    let damage = match parse_document_bytes(&content) {
        Ok(value) => return Ok(Ok(Some(value))),
        Err(damage) => damage,
    };
    if restore && file_present_or_error(&backup_path(path)) {
        return Err(NeedsRecovery(path.to_path_buf()));
    }
    Ok(Err(Unreadable::Damaged(damage)))
}

/// The rules file reached through a link, read where it is: a damaged one is read from its last good copy `<file>.bak`,
/// which is not restored, so nothing there is renamed or written (`crate::permissions` reads a linked policy so).
fn read_in_place(lane: &InLane<MaintenanceIo>, path: &Path) -> Result<Option<Value>, Unreadable> {
    match read_document(lane, path, false) {
        Err(Unreadable::Damaged(problem)) => match read_document(lane, &backup_path(path), false) {
            Ok(Some(value)) => Ok(Some(value)),
            _ => Err(Unreadable::Damaged(problem)),
        },
        read => read,
    }
}

fn read_in_place_fast(path: &Path) -> Result<Option<Value>, Unreadable> {
    match read_document_fast(path, false).expect("restore=false never requires recovery") {
        Err(Unreadable::Damaged(problem)) => match read_document_fast(&backup_path(path), false).expect("restore=false never requires recovery") {
            Ok(Some(value)) => Ok(Some(value)),
            _ => Err(Unreadable::Damaged(problem)),
        },
        read => read,
    }
}

fn fold_document(config: &mut HookConfig, entry: &HookConfigEntry, parsed: &Value) {
    if parsed.get("disableAllHooks").is_some() {
        config.disabled = parsed.get("disableAllHooks") == Some(&Value::Bool(true));
    }
    let report = config_report(parsed);
    if report.standard {
        if !report.invalid_events.is_empty() {
            config.partial(&entry.path, format!("{} malformed hook event(s) ignored", report.invalid_events.len()));
        }
        merge_events(&mut config.events, parse_standard(parsed, &entry.path, entry));
    } else {
        let rules = normalize_rules(parsed);
        if rules.is_empty() && !report.invalid_events.is_empty() {
            config.partial(&entry.path, format!("no usable hooks: {} malformed event(s) under \"hooks\"", report.invalid_events.len()));
        }
        config.legacy_rules.extend(rules);
    }
}

/// Fast, read-only configuration loader for the dedicated hooks I/O pool. Caches `config.json` and
/// `settings.json` by content hash and `plugins/registry.json` by racy-safe metadata fingerprint,
/// returning [`FastLoad::NeedsRecovery`] only when a damaged state file actually needs `.bak`
/// restoration on the maintenance lane.
pub(crate) fn load_config_fast(
    sources: &Mutex<SourceCache>,
    data_dir: &Path,
    cwd: &Path,
    env_file: Option<&Path>,
    previous: Option<Arc<HookConfig>>,
) -> FastLoad {
    let (trusted, plugins) = if env_file.is_some() {
        (Arc::new(HashSet::new()), Vec::new())
    } else {
        let mut cache = sources.lock().unwrap_or_else(|e| e.into_inner());
        let trusted = cache.trusted_projects(data_dir);
        let plugins = match cache.plugins(data_dir) {
            Ok(plugins) => plugins,
            Err(NeedsRecovery(path)) => return FastLoad::NeedsRecovery(path),
        };
        (trusted, plugins)
    };
    let entries = config_entries(&HookSources { env_file, data_dir, project_dir: cwd, trusted_projects: &trusted, plugins: &plugins });
    let project_exists = path_exists(cwd);
    let linked: Vec<bool> = entries.iter().map(|entry| entry.source_type == SourceType::Data && link_below_fast(data_dir, &entry.path).is_some()).collect();
    let merges = linked.contains(&true).then(|| data_dir.join(connector_merges::PENDING_FILE));
    let held = previous.as_ref().is_some_and(|previous| previous.connectors_denied.is_some());
    let (mut key, mut cacheable) = cache_key(&entries);
    if let Some(merges) = &merges {
        match stamp(merges) {
            Ok(found) => key.push_str(&format!("\n{}|{}", merges.display(), found.unwrap_or_default())),
            Err(()) => cacheable = false,
        }
    }
    if cacheable && let Some(previous) = previous.filter(|p| p.key == key) {
        let unread = |merges: &PathBuf| read_merges_fast(merges) == Merges::Unreadable;
        if previous.connectors_denied.is_none() || merges.as_ref().is_some_and(unread) {
            return FastLoad::Ready(Loaded { config: previous, project_exists, fresh: false });
        }
    }
    let mut config = HookConfig::default();
    let renames = match merges.as_ref().map(|merges| (merges, read_merges_fast(merges))) {
        None => Vec::new(),
        Some((_, Merges::Groups(groups))) => connector_merges::renames(&groups),
        Some((merges, Merges::Unreadable)) => {
            let file = entries.iter().zip(&linked).find(|(_, linked)| **linked).map(|(entry, _)| entry.path.display().to_string()).unwrap_or_default();
            config.connectors_denied = Some(format!(
                "connector tools are unavailable: {} does not read, so the hooks in {file}, kept through a link, may name a connector merged since and cannot be judged; repair that record",
                merges.display()
            ));
            if !held {
                config.partial(merges, "the connector merge record does not read: connector tool calls are denied until it does".to_owned());
            }
            Vec::new()
        }
    };
    let rules_path = env_file.map_or_else(|| data_dir.join("hooks.json"), Path::to_path_buf);
    let rules_linked = link_below_fast(data_dir, &rules_path).is_some();
    let rules_path = std::path::absolute(&rules_path).unwrap_or(rules_path);
    let read_rules = |path: &Path| {
        if rules_linked { Ok(read_in_place_fast(path)) } else { read_document_fast(path, true) }
    };
    let mut rules_visited = false;
    let mut rules_fallback: Option<Vec<Value>> = None;
    for (entry, linked) in entries.iter().zip(&linked) {
        let is_rules = entry.path == rules_path;
        let read = if is_rules {
            rules_visited = true;
            match read_rules(&entry.path) {
                Ok(read) => read,
                Err(NeedsRecovery(path)) => return FastLoad::NeedsRecovery(path),
            }
        } else {
            read_document_fast(&entry.path, false).expect("restore=false never requires recovery")
        };
        let mut parsed = match read {
            Ok(Some(parsed)) => parsed,
            Ok(None) => continue,
            Err(unreadable) => {
                cacheable &= !matches!(unreadable, Unreadable::Io(_));
                config.unread(&entry.path, unreadable);
                continue;
            }
        };
        if *linked {
            connector_merges::rename_in_hooks(&mut parsed, &renames);
        }
        if is_rules {
            rules_fallback = Some(normalize_rules(&parsed));
        }
        fold_document(&mut config, entry, &parsed);
    }
    let fallback = if rules_visited {
        rules_fallback
    } else {
        match read_rules(&rules_path) {
            Ok(Ok(Some(mut document))) => {
                if env_file.is_none() && rules_linked {
                    connector_merges::rename_in_hooks(&mut document, &renames);
                }
                Some(normalize_rules(&document))
            }
            Ok(_) => None,
            Err(NeedsRecovery(path)) => return FastLoad::NeedsRecovery(path),
        }
    };
    config.fallback_rules = fallback.unwrap_or_default();
    config.standard = !config.events.is_empty();
    config.key = if cacheable { key } else { String::new() };
    FastLoad::Ready(Loaded { config: Arc::new(config), project_exists, fresh: true })
}

/// What a load at `cwd` finds, read without writing anything: the hooks files in scope, and the configuration they make, or
/// the damaged file a load would first restore from its `.bak` (the hook bus does that on its next load), left as it is.
pub struct Inspection {
    pub entries: Vec<HookConfigEntry>,
    pub loaded: Result<Loaded, PathBuf>,
}

/// [`Inspection`] of the files at `cwd`, reusing `previous` while no file changed.
pub fn inspect_config(data_dir: &Path, cwd: &Path, env_file: Option<&Path>, previous: Option<Arc<HookConfig>>) -> Inspection {
    let sources = Mutex::new(SourceCache::default());
    let loaded = match load_config_fast(&sources, data_dir, cwd, env_file, previous) {
        FastLoad::Ready(loaded) => Ok(loaded),
        FastLoad::NeedsRecovery(path) => Err(path),
    };
    let (trusted, plugins) = if env_file.is_some() {
        (Arc::new(HashSet::new()), Vec::new())
    } else {
        let mut cache = sources.into_inner().unwrap_or_else(|e| e.into_inner());
        (cache.trusted_projects(data_dir), cache.plugins(data_dir).unwrap_or_default())
    };
    let entries = config_entries(&HookSources { env_file, data_dir, project_dir: cwd, trusted_projects: &trusted, plugins: &plugins });
    Inspection { entries, loaded }
}

/// Loads the configuration that applies at `cwd`, reusing `previous` while no file changed. A data-dir hooks file reached
/// through a link is read through the connector merges recorded for it (`crate::connector_merges`), and every connector
/// tool call is denied while that record does not read ([`HookConfig::connectors_denied`]); the other files were rewritten
/// by the migration and the record is not read for them. The rules file is repaired only when it is not reached through a
/// link; through one, a damaged rules file is read from its backup ([`read_in_place`]).
pub fn load_config(lane: &InLane<MaintenanceIo>, data_dir: &Path, cwd: &Path, env_file: Option<&Path>, previous: Option<Arc<HookConfig>>) -> Loaded {
    let (trusted, plugins) =
        if env_file.is_some() { (HashSet::new(), Vec::new()) } else { (read_trusted_projects(lane, data_dir), read_registry(lane, data_dir)) };
    let entries = config_entries(&HookSources { env_file, data_dir, project_dir: cwd, trusted_projects: &trusted, plugins: &plugins });
    #[allow(clippy::disallowed_methods, reason = "runs as a maintenance-lane job (InLane proof)")]
    let project_exists = cwd.exists();
    let linked: Vec<bool> =
        entries.iter().map(|entry| entry.source_type == SourceType::Data && mixdog_statefile::link_below(lane, data_dir, &entry.path).is_some()).collect();
    let merges = linked.contains(&true).then(|| data_dir.join(connector_merges::PENDING_FILE));
    let held = previous.as_ref().is_some_and(|previous| previous.connectors_denied.is_some());
    let (mut key, mut cacheable) = cache_key(&entries);
    if let Some(merges) = &merges {
        match stamp(merges) {
            Ok(found) => key.push_str(&format!("\n{}|{}", merges.display(), found.unwrap_or_default())),
            Err(()) => cacheable = false,
        }
    }
    if cacheable && let Some(previous) = previous.filter(|p| p.key == key) {
        // A record that did not read is read again each time, until it does.
        let unread = |merges: &PathBuf| connector_merges::read_merges(lane, merges) == Merges::Unreadable;
        if previous.connectors_denied.is_none() || merges.as_ref().is_some_and(unread) {
            return Loaded { config: previous, project_exists, fresh: false };
        }
    }
    let mut config = HookConfig::default();
    let renames = match merges.as_ref().map(|merges| (merges, connector_merges::read_merges(lane, merges))) {
        None => Vec::new(),
        Some((_, Merges::Groups(groups))) => connector_merges::renames(&groups),
        Some((merges, Merges::Unreadable)) => {
            let file = entries.iter().zip(&linked).find(|(_, linked)| **linked).map(|(entry, _)| entry.path.display().to_string()).unwrap_or_default();
            config.connectors_denied = Some(format!(
                "connector tools are unavailable: {} does not read, so the hooks in {file}, kept through a link, may name a connector merged since and cannot be judged; repair that record",
                merges.display()
            ));
            if !held {
                config.partial(merges, "the connector merge record does not read: connector tool calls are denied until it does".to_owned());
            }
            Vec::new()
        }
    };
    let rules_path = env_file.map_or_else(|| data_dir.join("hooks.json"), Path::to_path_buf);
    let rules_linked = mixdog_statefile::link_below(lane, data_dir, &rules_path).is_some();
    let rules_path = std::path::absolute(&rules_path).unwrap_or(rules_path);
    let read_rules = |path: &Path| if rules_linked { read_in_place(lane, path) } else { read_document(lane, path, true) };
    let mut rules_visited = false;
    let mut rules_fallback: Option<Vec<Value>> = None;
    for (entry, linked) in entries.iter().zip(&linked) {
        let is_rules = entry.path == rules_path;
        let read = if is_rules {
            rules_visited = true;
            read_rules(&entry.path)
        } else {
            read_document(lane, &entry.path, false)
        };
        let mut parsed = match read {
            Ok(Some(parsed)) => parsed,
            Ok(None) => continue,
            Err(unreadable) => {
                cacheable &= !matches!(unreadable, Unreadable::Io(_));
                config.unread(&entry.path, unreadable);
                continue;
            }
        };
        if *linked {
            connector_merges::rename_in_hooks(&mut parsed, &renames);
        }
        if is_rules {
            rules_fallback = Some(normalize_rules(&parsed));
        }
        fold_document(&mut config, entry, &parsed);
    }
    let fallback = if rules_visited {
        rules_fallback
    } else {
        read_rules(&rules_path).ok().flatten().map(|mut document| {
            if env_file.is_none() && rules_linked {
                connector_merges::rename_in_hooks(&mut document, &renames);
            }
            normalize_rules(&document)
        })
    };
    config.fallback_rules = fallback.unwrap_or_default();
    config.standard = !config.events.is_empty();
    config.key = if cacheable { key } else { String::new() };
    Loaded { config: Arc::new(config), project_exists, fresh: true }
}
