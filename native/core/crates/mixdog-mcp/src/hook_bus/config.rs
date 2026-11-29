//! The merged hooks configuration for a working directory: every hooks file in scope (user
//! data, project, plugins) parsed once per file-stamp set, standard events merged, legacy rules
//! collected, and the parse problems recorded (Node `config-loader.mjs`).

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;
use serde_json::Value;

use super::rules::normalize_rules;
use crate::connector_merges;
use crate::connector_merges::Merges;
use crate::hooks::HookConfigEntry;
use crate::hooks::HookEvents;
use crate::hooks::HookSources;
use crate::hooks::SourceType;
use crate::hooks::config_entries;
use crate::hooks::config_report;
use crate::hooks::merge_events;
use crate::hooks::parse_standard;
use crate::hooks::read_trusted_projects;
use crate::plugins::read_registry;

#[derive(Default)]
pub struct HookConfig {
    /// The file stamps this was parsed from; empty when it must not be reused.
    pub key: String,
    pub standard: bool,
    pub disabled: bool,
    pub events: HookEvents,
    pub legacy_rules: Vec<Value>,
    /// `(file, problem)`, reported once when the configuration is (re)parsed.
    pub errors: Vec<(PathBuf, String)>,
    /// The rules the rules file itself holds (its `toolBefore` list), used when no hooks file
    /// supplied legacy rules.
    pub fallback_rules: Vec<Value>,
    /// Why every connector tool call is denied: a hooks file reached through a link is in scope while the connector merge
    /// record does not read, so a rule of it naming a merged-away server cannot be judged.
    pub connectors_denied: Option<String>,
}

pub struct Loaded {
    pub config: Arc<HookConfig>,
    /// The working directory exists (otherwise commands run in the process directory).
    pub project_exists: bool,
    /// Parsed now rather than served from the previous load.
    pub fresh: bool,
}

/// A file's size and mtime, `None` without a file; `Err` when it cannot be stat'ed.
#[allow(clippy::disallowed_methods, reason = "runs as a maintenance-lane job (InLane proof)")]
pub(crate) fn stamp(path: &Path) -> Result<Option<String>, ()> {
    match std::fs::metadata(path) {
        Ok(meta) => {
            let modified = meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
            Ok(Some(format!("{}:{modified}", meta.len())))
        }
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => Ok(None),
        Err(_) => Err(()),
    }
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
    Damaged(String),
    /// A real I/O error: the load is not cached, so it is retried.
    Io(String),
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
    let damage = if mixdog_statefile::holds_no_data(&content) {
        "the file holds no data (empty or NUL-filled)".to_owned()
    } else {
        match mixdog_statefile::parse_json_text(&content) {
            Ok(value) => return Ok(Some(value)),
            // The `SyntaxError` message of Node's `JSON.parse`, which `hook:error` reports.
            Err(error) => mixdog_statefile::json_text_problem(&content).unwrap_or_else(|| unreachable!("the parser refused the text: {error}")),
        }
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

/// The rules file reached through a link, read where it is: a damaged one is read from its last good copy `<file>.bak`,
/// which is not restored, so nothing there is renamed or written (`crate::permissions` reads a linked policy so).
fn read_in_place(lane: &InLane<MaintenanceIo>, path: &Path) -> Result<Option<Value>, Unreadable> {
    match read_document(lane, path, false) {
        Err(Unreadable::Damaged(problem)) => {
            let mut backup = path.as_os_str().to_owned();
            backup.push(".bak");
            match read_document(lane, Path::new(&backup), false) {
                Ok(Some(value)) => Ok(Some(value)),
                _ => Err(Unreadable::Damaged(problem)),
            }
        }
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
            config.errors.push((entry.path.clone(), format!("ignored malformed hook event(s): {}", report.invalid_events.join(", "))));
        }
        merge_events(&mut config.events, parse_standard(parsed, &entry.path, entry));
    } else {
        let rules = normalize_rules(parsed);
        if rules.is_empty() && !report.invalid_events.is_empty() {
            config.errors.push((entry.path.clone(), format!("no usable hooks: malformed event(s) under \"hooks\": {}", report.invalid_events.join(", "))));
        }
        config.legacy_rules.extend(rules);
    }
}

/// Loads the configuration that applies at `cwd`, reusing `previous` while no file changed. A data-dir hooks file reached
/// through a link is read through the connector merges recorded for it (`crate::connector_merges`), and every connector
/// tool call is denied while that record does not read ([`HookConfig::connectors_denied`]); the other files were rewritten
/// by the migration and the record is not read for them. The rules file is repaired only when it is not reached through a
/// link; through one, a damaged rules file is read from its backup ([`read_in_place`]).
pub fn load_config(lane: &InLane<MaintenanceIo>, data_dir: &Path, cwd: &Path, env_file: Option<&Path>, previous: Option<Arc<HookConfig>>) -> Loaded {
    let trusted = read_trusted_projects(lane, data_dir);
    let plugins = read_registry(lane, data_dir);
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
                config.errors.push((merges.clone(), "the connector merge record does not read: connector tool calls are denied until it does".to_owned()));
            }
            Vec::new()
        }
    };
    let rules_path = env_file.map_or_else(|| data_dir.join("hooks.json"), Path::to_path_buf);
    let rules_linked = mixdog_statefile::link_below(lane, data_dir, &rules_path).is_some();
    let rules_path = std::path::absolute(&rules_path).unwrap_or(rules_path);
    let read_rules = |path: &Path| if rules_linked { read_in_place(lane, path) } else { read_document(lane, path, true) };
    for (entry, linked) in entries.iter().zip(&linked) {
        let read = if entry.path == rules_path { read_rules(&entry.path) } else { read_document(lane, &entry.path, false) };
        let mut parsed = match read {
            Ok(Some(parsed)) => parsed,
            Ok(None) => continue,
            Err(Unreadable::Damaged(problem)) => {
                config.errors.push((entry.path.clone(), problem));
                continue;
            }
            Err(Unreadable::Io(problem)) => {
                cacheable = false;
                config.errors.push((entry.path.clone(), problem));
                continue;
            }
        };
        if *linked {
            connector_merges::rename_in_hooks(&mut parsed, &renames);
        }
        fold_document(&mut config, entry, &parsed);
    }
    let fallback = read_rules(&rules_path).ok().flatten().map(|mut document| {
        if env_file.is_none() && rules_linked {
            connector_merges::rename_in_hooks(&mut document, &renames);
        }
        normalize_rules(&document)
    });
    config.fallback_rules = fallback.unwrap_or_default();
    config.standard = !config.events.is_empty();
    config.key = if cacheable { key } else { String::new() };
    Loaded { config: Arc::new(config), project_exists, fresh: true }
}
