//! Engine resolution. Fixed order, first hit wins:
//!   1. project config  `.mixdog/tidy.json` `{engines:{<id>:{command,args,cwd?}}}`
//!   2. project-local   `node_modules/.bin`, `.venv/{bin,Scripts}`, `venv/{bin,Scripts}`
//!   3. PATH
//!   4. managed         `<data>/tools/<id>/<version>/<binPath>`
//!
//! Anything still unresolved is reported as `source: "missing"` with an install hint.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use mixdog_rt::DurabilityIo;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::lane::on_lane;

use super::catalog::{EngineEntry, engine_entry, engines_for_languages};
use super::install::{managed_engine_binary, manifest_asset, read_engines_manifest};
use super::languages::project_relative;
use super::process::{PathIndex, Processes, RunOptions, map_limit, which};

pub const DEFAULT_DOWNLOAD_POLICY: &str = "auto";
const DOWNLOAD_POLICIES: [&str; 3] = ["ask", "auto", "never"];
const TIDY_CONFIG_RELATIVE_PATH: &str = ".mixdog/tidy.json";
const VERSION_PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// One `engines.<id>` entry of `.mixdog/tidy.json`, as the engine will be run.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConfiguredEngine {
    /// A relative command with a directory part is resolved against the project root. `None`:
    /// the engine is resolved the normal way and `args`/`cwd` apply to it.
    pub command: Option<String>,
    pub args: Vec<String>,
    /// Absolute directory inside the project the engine runs in.
    pub cwd: Option<PathBuf>,
}

/// `structural` of `.mixdog/tidy.json`: rules the project turns off and paths it keeps from the
/// structural pass.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StructuralConfig {
    /// Rule ids (every language's pack of that rule) or pack ids (`<language>/<rule>`).
    pub disable: Vec<String>,
    /// Project-relative files or directories, matched at directory boundaries.
    pub exclude: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct TidyConfig {
    pub engines: HashMap<String, ConfiguredEngine>,
    pub structural: StructuralConfig,
    /// `policy.downloads`, validated; empty when the file does not set it.
    pub downloads: String,
    pub present: bool,
    /// Why the file cannot be honoured. Non-empty fails the call: nothing falls back.
    pub error: String,
}

/// Reads `.mixdog/tidy.json` on the lane; a file that cannot be honoured comes back with `error`.
async fn read_tidy_config(lane: DurabilityIo, cwd: &Path) -> TidyConfig {
    let owned = cwd.to_owned();
    on_lane(lane, move || read_tidy_config_blocking(&owned))
        .await
        .unwrap_or_else(|e| TidyConfig { error: format!("cannot read {TIDY_CONFIG_RELATIVE_PATH}: {e}"), ..Default::default() })
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn read_tidy_config_blocking(cwd: &Path) -> TidyConfig {
    let path = cwd.join(".mixdog").join("tidy.json");
    // Absent means no entry at that path; a link to nothing is an entry that cannot be read.
    match std::fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return TidyConfig::default(),
        Err(e) => return TidyConfig { present: true, error: format!("cannot read {TIDY_CONFIG_RELATIVE_PATH}: {e}"), ..Default::default() },
        Ok(_) => {}
    }
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) => return TidyConfig { present: true, error: format!("cannot read {TIDY_CONFIG_RELATIVE_PATH}: {e}"), ..Default::default() },
    };
    match parse_tidy_config(&text, cwd) {
        Ok(config) => TidyConfig { present: true, ..config },
        Err(e) => TidyConfig { present: true, error: format!("{TIDY_CONFIG_RELATIVE_PATH}: {e}"), ..Default::default() },
    }
}

/// Parses the project config, refusing anything it could only honour by guessing. Blocking: an
/// engine `cwd` is checked on disk.
#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn parse_tidy_config(text: &str, root: &Path) -> Result<TidyConfig, String> {
    let parsed: Value = serde_json::from_str(text).map_err(|e| format!("not valid JSON: {e}"))?;
    let obj = parsed.as_object().ok_or("the top level must be a JSON object")?;
    let mut config = TidyConfig::default();
    match obj.get("engines") {
        None | Some(Value::Null) => {}
        Some(Value::Object(engines)) => {
            for (id, entry) in engines {
                config.engines.insert(id.clone(), configured_engine(id, entry, root)?);
            }
        }
        Some(_) => return Err("engines must be an object of engine id to {command, args?, cwd?}".into()),
    }
    match obj.get("policy") {
        None | Some(Value::Null) => {}
        Some(Value::Object(policy)) => match policy.get("downloads") {
            None | Some(Value::Null) => {}
            Some(Value::String(s)) if DOWNLOAD_POLICIES.contains(&mixdog_js::js_trim(s).to_lowercase().as_str()) => {
                config.downloads = mixdog_js::js_trim(s).to_lowercase()
            }
            Some(other) => return Err(format!("policy.downloads is {other}, not one of {}", DOWNLOAD_POLICIES.join(", "))),
        },
        Some(_) => return Err("policy must be an object".into()),
    }
    match obj.get("structural") {
        None | Some(Value::Null) => {}
        Some(Value::Object(s)) => config.structural = structural_config(s)?,
        Some(_) => return Err("structural must be an object of disable?, exclude?".into()),
    }
    Ok(config)
}

fn string_list(value: Option<&Value>, key: &str) -> Result<Vec<String>, String> {
    match value {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| v.as_str().map(mixdog_js::js_trim).filter(|s| !s.is_empty()).map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| format!("{key} must be an array of non-empty strings")),
        Some(_) => Err(format!("{key} must be an array of non-empty strings")),
    }
}

/// `structural.disable` must name shipped rules and `structural.exclude` paths inside the project:
/// a name that matches nothing would silently disable or exclude nothing.
fn structural_config(s: &serde_json::Map<String, Value>) -> Result<StructuralConfig, String> {
    if let Some(key) = s.keys().find(|k| *k != "disable" && *k != "exclude") {
        return Err(format!("structural.{key} is not a setting tidy has; it takes disable and exclude"));
    }
    let disable = string_list(s.get("disable"), "structural.disable")?;
    let (packs, _) = super::structural::load_rule_packs();
    if let Some(unknown) = disable.iter().find(|d| !packs.iter().any(|p| p.id == **d || p.rules.contains(d))) {
        return Err(format!("structural.disable names \"{unknown}\", which is neither a rule id nor a pack id tidy ships (see action rules)"));
    }
    let mut exclude = Vec::new();
    for raw in string_list(s.get("exclude"), "structural.exclude")? {
        let path = super::languages::normalize_rel(&raw);
        if Path::new(&path).has_root() || Path::new(&path).is_absolute() || path.split('/').any(|part| part == "..") {
            return Err(format!("structural.exclude entry \"{raw}\" must be a path inside the project, relative to it"));
        }
        exclude.push(path.trim_end_matches('/').to_owned());
    }
    Ok(StructuralConfig { disable, exclude })
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn configured_engine(id: &str, entry: &Value, root: &Path) -> Result<ConfiguredEngine, String> {
    if engine_entry(id).is_none() {
        return Err(format!("engines.{id} is not an engine tidy knows"));
    }
    let e = entry.as_object().ok_or_else(|| format!("engines.{id} must be an object of command?, args?, cwd?"))?;
    let command = match e.get("command") {
        None => None,
        Some(Value::String(c)) if !mixdog_js::js_trim(c).is_empty() => Some(c.clone()),
        _ => return Err(format!("engines.{id}.command must be a non-empty string")),
    };
    let args = match e.get("args") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) => a
            .iter()
            .map(|v| v.as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| format!("engines.{id}.args must be an array of strings"))?,
        Some(_) => return Err(format!("engines.{id}.args must be an array of strings")),
    };
    let cwd = match e.get("cwd") {
        None | Some(Value::Null) => None,
        Some(Value::String(d)) if !d.is_empty() => {
            // Containment and the engine's file arguments come from where the directory really
            // is: a link or junction inside the project can lead anywhere, at any depth.
            let full = if Path::new(d).is_absolute() { PathBuf::from(d) } else { root.join(d) };
            let real_root = std::fs::canonicalize(root).map_err(|e| format!("the project root cannot be resolved: {e}"))?;
            let real = std::fs::canonicalize(&full).map_err(|e| format!("engines.{id}.cwd {d} cannot be resolved: {e}"))?;
            if !real.is_dir() {
                return Err(format!("engines.{id}.cwd {d} is not a directory"));
            }
            let rel = project_relative(&real_root, &real)
                .ok_or_else(|| format!("engines.{id}.cwd {d} is not inside the project: it resolves to {}", real.display()))?;
            Some(if rel.is_empty() { root.to_owned() } else { root.join(rel) })
        }
        Some(_) => return Err(format!("engines.{id}.cwd must be a non-empty string")),
    };
    // `tools/fmt` names a file in the project; a bare name is looked up on PATH.
    let command = command.map(|command| {
        let path = Path::new(&command);
        if !path.has_root() && path.components().count() > 1 { root.join(path).to_string_lossy().into_owned() } else { command }
    });
    Ok(ConfiguredEngine { command, args, cwd })
}

#[derive(Debug, PartialEq)]
pub struct DownloadPolicy {
    pub downloads: String,
    pub source: &'static str,
    pub warning: Option<String>,
}

impl DownloadPolicy {
    pub(super) fn to_json(&self) -> Value {
        let mut v = json!({"downloads": self.downloads, "source": self.source});
        if let Some(w) = &self.warning {
            v["warning"] = json!(w);
        }
        v
    }
}

/// Effective download policy. Project config (validated when read) wins over the environment
/// override; an unknown environment value falls back to the default and is reported.
fn resolve_download_policy(config: &TidyConfig, env_value: Option<&str>) -> DownloadPolicy {
    let from_config = config.downloads.clone();
    let from_env = mixdog_js::js_trim(env_value.unwrap_or("")).to_lowercase();
    let chosen = if from_config.is_empty() { from_env } else { from_config.clone() };
    if chosen.is_empty() {
        return DownloadPolicy { downloads: DEFAULT_DOWNLOAD_POLICY.into(), source: "default", warning: None };
    }
    if !DOWNLOAD_POLICIES.contains(&chosen.as_str()) {
        return DownloadPolicy {
            downloads: DEFAULT_DOWNLOAD_POLICY.into(),
            source: "default",
            warning: Some(format!("tidy.downloads \"{chosen}\" is not one of {}; using {DEFAULT_DOWNLOAD_POLICY}", DOWNLOAD_POLICIES.join(", "))),
        };
    }
    DownloadPolicy { downloads: chosen, source: if from_config.is_empty() { "env" } else { "project-config" }, warning: None }
}

fn bin_names(name: &str) -> Vec<String> {
    if cfg!(windows) { [".exe", ".cmd", ".bat", ""].iter().map(|s| format!("{name}{s}")).collect() } else { vec![name.to_owned()] }
}

/// First on-disk file name `name` takes inside `dir`. Blocking: a lane job's body.
#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
pub fn first_existing(dir: &Path, name: &str) -> Option<PathBuf> {
    bin_names(name).into_iter().map(|c| dir.join(c)).find(|p| p.exists())
}

/// Why a lookup has no answer: its lane job never ran. That says nothing about the project, so the
/// engine is reported `unavailable` and neither "missing" nor replaced by another binary.
fn unrun(what: &str) -> String {
    format!("{what} could not be looked up: its lane did not run the check")
}

fn unavailable(base: Resolved, why: String) -> Resolved {
    Resolved { source: "unavailable".into(), unavailable: Some(why), ..base }
}

async fn project_local_binary(lane: DurabilityIo, cwd: &Path, entry: &'static EngineEntry) -> Result<Option<PathBuf>, String> {
    // The entry is looked up again inside the job: the job owns only an id.
    let (cwd, id) = (cwd.to_owned(), entry.id.clone());
    on_lane(lane, move || engine_entry(&id).and_then(|entry| project_local_binary_blocking(&cwd, entry))).await.map_err(|_| unrun("The project-local binary"))
}

fn project_local_binary_blocking(cwd: &Path, entry: &EngineEntry) -> Option<PathBuf> {
    let venv_bins: [&str; 2] = if cfg!(windows) { ["Scripts", "bin"] } else { ["bin", "Scripts"] };
    for root in &entry.project_local {
        if root == "node"
            && let Some(f) = first_existing(&cwd.join("node_modules").join(".bin"), &entry.bin)
        {
            return Some(f);
        }
        if root == "venv" {
            for venv in [".venv", "venv"] {
                for bin_dir in venv_bins {
                    if let Some(f) = first_existing(&cwd.join(venv).join(bin_dir), &entry.bin) {
                        return Some(f);
                    }
                }
            }
        }
    }
    None
}

/// Which of an engine's marker config files the project already has, named from the project:
/// the nearest one from the directory the engine runs in up to the project, as an engine that
/// looks upward from where it runs would find it.
async fn project_config_file_for(lane: DurabilityIo, cwd: &Path, engine_dir: &Path, entry: &'static EngineEntry) -> Result<Option<String>, String> {
    let (cwd, dir, id) = (cwd.to_owned(), engine_dir.to_owned(), entry.id.clone());
    on_lane(lane, move || {
        let entry = engine_entry(&id)?;
        dir.ancestors().take_while(|at| at.starts_with(&cwd)).find_map(|at| {
            let file = project_config_file_blocking(at, entry)?;
            let below = at.strip_prefix(&cwd).ok()?.to_string_lossy().replace('\\', "/");
            Some(if below.is_empty() { file } else { format!("{below}/{file}") })
        })
    })
    .await
    .map_err(|_| unrun("The project's config for this engine"))
}

/// The catalog languages of the plugins a dprint configuration lists, `extends` followed the way
/// dprint follows it for local files (remote ones cannot be read here and add nothing).
#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn dprint_languages_blocking(file: &Path, depth: usize) -> Vec<String> {
    let mut claimed: Vec<String> = Vec::new();
    let Ok(text) = std::fs::read_to_string(file) else { return claimed };
    let Ok(config) = serde_json::from_str::<serde_json::Value>(&strip_jsonc(&text)) else { return claimed };
    for plugin in config.get("plugins").and_then(|p| p.as_array()).into_iter().flatten().filter_map(|p| p.as_str()) {
        let name = plugin.rsplit('/').next().unwrap_or(plugin).to_ascii_lowercase();
        let langs: &[&str] = if name.contains("typescript") {
            &["javascript", "typescript"]
        } else if name.contains("json") {
            &["json"]
        } else if name.contains("markdown") {
            &["markdown"]
        } else if name.contains("toml") {
            &["toml"]
        } else {
            &[]
        };
        claimed.extend(langs.iter().map(|l| (*l).to_owned()));
    }
    if depth < 8 {
        let extends = match config.get("extends") {
            Some(serde_json::Value::String(s)) => vec![s.clone()],
            Some(serde_json::Value::Array(a)) => a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect(),
            _ => Vec::new(),
        };
        let base = file.parent().unwrap_or(Path::new(""));
        for target in extends.iter().filter(|t| !t.starts_with("http://") && !t.starts_with("https://")) {
            claimed.extend(dprint_languages_blocking(&base.join(target), depth + 1));
        }
    }
    claimed
}

/// JSON with the comments and trailing commas dprint's configuration allows removed.
fn strip_jsonc(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if c == '\\' {
                out.extend(chars.next());
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match (c, chars.peek()) {
            ('/', Some('/')) => {
                while chars.peek().is_some_and(|n| *n != '\n') {
                    chars.next();
                }
            }
            ('/', Some('*')) => {
                chars.next();
                while let Some(n) = chars.next() {
                    if n == '*' && chars.peek() == Some(&'/') {
                        chars.next();
                        break;
                    }
                }
            }
            (']' | '}', _) => {
                let kept = out.trim_end().len();
                if out[..kept].ends_with(',') {
                    out.truncate(kept - 1);
                }
                out.push(c);
            }
            _ => {
                in_string = c == '"';
                out.push(c);
            }
        }
    }
    out
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn project_config_file_blocking(cwd: &Path, entry: &EngineEntry) -> Option<String> {
    if let Some(f) = entry.config_files.iter().find(|f| cwd.join(f).exists()) {
        return Some(f.clone());
    }
    let toml = entry.toml_config.as_ref()?;
    std::fs::read_to_string(cwd.join(&toml.file)).ok().filter(|t| t.contains(&toml.section)).map(|_| toml.file.clone())
}

/// The engine's binary on PATH; the lookups list directories, so they run as one lane job.
async fn path_binary(
    lane: DurabilityIo,
    entry: &'static EngineEntry,
    env: Option<&HashMap<String, String>>,
    index: &Arc<PathIndex>,
) -> Result<Option<PathBuf>, String> {
    let (env, index, id) = (env.cloned(), index.clone(), entry.id.clone());
    on_lane(lane, move || {
        let entry = engine_entry(&id)?;
        std::iter::once(&entry.bin).chain(entry.alt_bins.iter()).find_map(|name| which(name, env.as_ref(), Some(&index)))
    })
    .await
    .map_err(|_| unrun("The PATH lookup"))
}

#[derive(Debug, Clone, Default)]
pub struct Resolved {
    pub id: String,
    pub kind: Vec<String>,
    pub languages: Vec<String>,
    pub install_hint: String,
    /// `project-config | project-local | path | managed | missing`
    pub source: String,
    pub path: String,
    pub command: String,
    pub args: Vec<String>,
    pub cwd: Option<String>,
    pub version: String,
    pub missing: bool,
    pub installable: bool,
    pub skipped: Option<String>,
    pub suppressed_by: Vec<String>,
    pub config_file: Option<String>,
    pub toolchain: bool,
    pub module_path: Option<String>,
    /// A lookup that decides what this engine is never ran (`source` is `unavailable`): the engine
    /// is not run and is not reported missing, and no other binary stands in for it.
    pub unavailable: Option<String>,
}

impl Resolved {
    pub fn runnable(&self) -> bool {
        !self.missing && self.skipped.is_none() && self.unavailable.is_none()
    }

    pub fn to_json(&self) -> Value {
        let mut v =
            json!({"id": self.id, "kind": self.kind, "languages": self.languages, "installHint": self.install_hint, "source": self.source, "path": self.path});
        let put = |v: &mut Value, k: &str, x: Value| v[k] = x;
        if !self.command.is_empty() {
            put(&mut v, "command", json!(self.command));
            put(&mut v, "args", json!(self.args));
        }
        for (k, x) in [("cwd", &self.cwd), ("skipped", &self.skipped), ("configFile", &self.config_file), ("modulePath", &self.module_path)] {
            if let Some(x) = x {
                put(&mut v, k, json!(x));
            }
        }
        if let Some(why) = &self.unavailable {
            put(&mut v, "unavailable", json!(why));
        }
        if !self.version.is_empty() {
            put(&mut v, "version", json!(self.version));
        }
        if self.missing {
            put(&mut v, "missing", json!(true));
        }
        if self.installable {
            put(&mut v, "installable", json!(true));
        }
        if !self.suppressed_by.is_empty() {
            put(&mut v, "suppressedBy", json!(self.suppressed_by));
        }
        if self.toolchain {
            put(&mut v, "toolchain", json!(true));
        }
        v
    }
}

fn command_for(entry: &EngineEntry, path: &Path) -> (String, Vec<String>) {
    // `zig fmt` / `dart format` / `dotnet format` are one engine reached through a
    // subcommand; the catalog carries the argv prefix.
    (path.to_string_lossy().into_owned(), entry.command.as_ref().map(|c| c[1..].to_vec()).unwrap_or_default())
}

/// Installable means "this platform has an asset", not merely "the manifest knows this engine".
fn installable(entry: &EngineEntry, manifest: &Value) -> bool {
    entry.managed && manifest_asset(manifest, &entry.id).is_some()
}

fn unresolved(entry: &EngineEntry) -> Resolved {
    Resolved {
        id: entry.id.clone(),
        kind: entry.kind.clone(),
        languages: entry.languages.clone(),
        install_hint: entry.install_hint.clone(),
        ..Default::default()
    }
}

/// An engine as the project config sets it: its own `command`, or the engine found the normal way
/// with the entry's `args` after any catalog prefix and its `cwd`.
async fn resolve_one(
    processes: &Processes,
    cwd: &Path,
    entry: &'static EngineEntry,
    config: &TidyConfig,
    env: Option<&HashMap<String, String>>,
    managed: (&Value, &Path),
    index: &Arc<PathIndex>,
) -> Resolved {
    let configured = config.engines.get(&entry.id);
    let dir = configured.and_then(|c| c.cwd.as_ref()).map(|d| d.to_string_lossy().into_owned());
    if let Some(command) = configured.and_then(|c| c.command.as_ref()) {
        return Resolved {
            source: "project-config".into(),
            path: command.clone(),
            command: command.clone(),
            args: configured.map(|c| c.args.clone()).unwrap_or_default(),
            cwd: dir,
            ..unresolved(entry)
        };
    }
    let mut found = locate(processes, cwd, entry, env, managed, index).await;
    if let Some(c) = configured {
        found.args.extend(c.args.iter().cloned());
        found.cwd = dir;
    }
    found
}

/// The engine found project-local, on PATH or managed, in that order.
async fn locate(
    processes: &Processes,
    cwd: &Path,
    entry: &'static EngineEntry,
    env: Option<&HashMap<String, String>>,
    managed: (&Value, &Path),
    index: &Arc<PathIndex>,
) -> Resolved {
    let (manifest, plugin_data) = managed;
    let lane = processes.durability();
    let base = unresolved(entry);
    match project_local_binary(processes.durability(), cwd, entry).await {
        Ok(Some(local)) => {
            let (command, args) = command_for(entry, &local);
            return Resolved { source: "project-local".into(), path: local.to_string_lossy().into_owned(), command, args, ..base };
        }
        Ok(None) => {}
        Err(why) => return unavailable(base, why),
    }
    if entry.project_local_only {
        return Resolved { source: "missing".into(), missing: true, ..base };
    }
    if entry.managed_module {
        let host = match path_binary(lane, entry, env, index).await {
            Ok(Some(host)) => host,
            Ok(None) => {
                let hint = if entry.host_install_hint.is_empty() { entry.install_hint.clone() } else { entry.host_install_hint.clone() };
                return Resolved { source: "missing".into(), missing: true, install_hint: hint, ..base };
            }
            Err(why) => return unavailable(base, why),
        };
        let host_path = host.to_string_lossy().into_owned();
        if entry.managed
            && !plugin_data.as_os_str().is_empty()
            && let Some((module, version)) = managed_engine_binary(processes, &entry.id, manifest, plugin_data).await
        {
            let module = module.to_string_lossy().into_owned();
            return Resolved { source: "managed".into(), path: module.clone(), command: host_path, version, module_path: Some(module), ..base };
        }
        return Resolved {
            source: "missing".into(),
            path: host_path.clone(),
            command: host_path,
            missing: true,
            installable: installable(entry, manifest),
            ..base
        };
    }
    match path_binary(lane, entry, env, index).await {
        Ok(Some(found)) => {
            let (command, args) = command_for(entry, &found);
            return Resolved { source: "path".into(), path: found.to_string_lossy().into_owned(), command, args, ..base };
        }
        Ok(None) => {}
        Err(why) => return unavailable(base, why),
    }
    if entry.managed
        && !plugin_data.as_os_str().is_empty()
        && let Some((path, version)) = managed_engine_binary(processes, &entry.id, manifest, plugin_data).await
    {
        let p = path.to_string_lossy().into_owned();
        return Resolved { source: "managed".into(), path: p.clone(), command: p, version, ..base };
    }
    Resolved { source: "missing".into(), missing: true, installable: installable(entry, manifest), ..base }
}

/// First version-looking token in a `--version` output, or empty.
pub fn parse_version_text(text: &str) -> String {
    let bytes = text.as_bytes();
    let run_end = |mut j: usize, keep: fn(&u8) -> bool| {
        while bytes.get(j).is_some_and(keep) {
            j += 1;
        }
        j
    };
    let dot_digit = |j: usize| bytes.get(j) == Some(&b'.') && bytes.get(j + 1).is_some_and(u8::is_ascii_digit);
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let mut j = run_end(i, u8::is_ascii_digit);
        if !dot_digit(j) {
            i = j;
            continue;
        }
        j = run_end(j + 1, u8::is_ascii_digit);
        if dot_digit(j) {
            j = run_end(j + 1, u8::is_ascii_digit);
        }
        if matches!(bytes.get(j), Some(b'-' | b'+')) && bytes.get(j + 1).is_some_and(u8::is_ascii_alphanumeric) {
            j = run_end(j + 1, |b| b.is_ascii_alphanumeric() || *b == b'.');
        }
        return text[i..j].to_owned();
    }
    String::new()
}

/// `\d+\.\d+(\.\d+)?` only.
fn parse_dotted(text: &str) -> String {
    let v = parse_version_text(text);
    v.split(['-', '+']).next().unwrap_or("").to_owned()
}

/// Answers the host-module version, cached by the caller on polled paths.
pub type HostModuleProbe = Arc<dyn Fn(Resolved) -> std::pin::Pin<Box<dyn std::future::Future<Output = String> + Send>> + Send + Sync>;

#[derive(Default)]
pub struct ResolveOptions {
    pub languages: Vec<String>,
    pub engine_ids: Vec<String>,
    pub plugin_data: PathBuf,
    pub manifest: Option<Value>,
    pub env: Option<HashMap<String, String>>,
    pub probe_versions: bool,
    pub host_module_probe: Option<HostModuleProbe>,
    pub cancel: Option<CancellationToken>,
}

pub struct Resolution {
    pub engines: Vec<Resolved>,
    pub policy: DownloadPolicy,
    pub config: TidyConfig,
    pub unknown_engines: Vec<String>,
}

impl Resolution {
    pub fn to_json(&self) -> Value {
        let mut v = json!({
            "engines": self.engines.iter().map(Resolved::to_json).collect::<Vec<_>>(),
            "policy": self.policy.to_json(),
            "config": {"path": TIDY_CONFIG_RELATIVE_PATH, "present": self.config.present},
        });
        if !self.config.error.is_empty() {
            v["config"]["error"] = json!(self.config.error);
        }
        if !self.unknown_engines.is_empty() {
            v["unknownEngines"] = json!(self.unknown_engines);
        }
        v
    }
}

/// Engines that can actually run: resolved, not suppressed, not config-gated.
#[cfg(test)]
fn runnable_engines(engines: &[Resolved]) -> Vec<&Resolved> {
    engines.iter().filter(|e| e.runnable()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, rel: &str, body: &str) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }

    fn bin(name: &str) -> String {
        if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() }
    }

    fn opts(ids: &[&str], path_dir: &Path) -> ResolveOptions {
        ResolveOptions {
            engine_ids: ids.iter().map(|s| (*s).to_owned()).collect(),
            env: Some(HashMap::from([("PATH".to_owned(), path_dir.to_string_lossy().into_owned())])),
            manifest: Some(json!({"engines": {}})),
            ..Default::default()
        }
    }

    /// A rule is disabled by its id or its pack id, and a name or path that matches nothing the
    /// project could mean is refused rather than ignored.
    #[test]
    fn structural_settings_name_shipped_rules_and_paths_inside_the_project() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let error = |text: &str| parse_tidy_config(text, root).err().unwrap_or_default();
        let config =
            parse_tidy_config(r#"{"structural":{"disable":["no-debug-statement","tsx/no-any-cast"],"exclude":["./scripts\\live/","gen.ts"]}}"#, root).unwrap();
        assert_eq!(
            config.structural,
            StructuralConfig { disable: vec!["no-debug-statement".into(), "tsx/no-any-cast".into()], exclude: vec!["scripts/live".into(), "gen.ts".into()] }
        );
        assert!(error(r#"{"structural":{"disable":["no-such-rule"]}}"#).contains("neither a rule id nor a pack id"));
        assert!(error(r#"{"structural":{"exclude":["../x"]}}"#).contains("must be a path inside the project"));
        assert!(error(r#"{"structural":{"ignore":[]}}"#).contains("structural.ignore is not a setting"));
        assert!(error(r#"{"structural":{"disable":"no-debug-statement"}}"#).contains("must be an array"));
    }

    #[tokio::test]
    async fn resolution_order_is_config_then_project_local_then_path_then_missing() {
        let project = tempfile::tempdir().unwrap();
        let path_dir = tempfile::tempdir().unwrap();
        write(path_dir.path(), &bin("shfmt"), "x");
        write(path_dir.path(), &bin("ruff"), "x");
        write(project.path(), &format!("node_modules/.bin/{}", bin("prettier")), "x");
        write(project.path(), ".mixdog/tidy.json", r#"{"engines":{"ruff":{"command":"/custom/ruff","args":["--x"]}}}"#);
        let r =
            resolve_engines(&Processes::for_tests(), project.path(), opts(&["ruff", "prettier", "shfmt", "stylua", "eslint", "nope"], path_dir.path())).await;
        let by = |id: &str| r.engines.iter().find(|e| e.id == id).unwrap();
        assert_eq!(
            (by("ruff").source.as_str(), by("ruff").command.as_str(), by("ruff").args.clone()),
            ("project-config", "/custom/ruff", vec!["--x".to_owned()])
        );
        assert_eq!(by("prettier").source, "project-local");
        assert_eq!(by("shfmt").source, "path");
        assert!(by("stylua").missing && by("stylua").source == "missing");
        assert!(by("eslint").missing, "project-local-only engines never come from PATH");
        assert_eq!(r.unknown_engines, ["nope"]);
        assert!(r.config.present);
    }

    #[tokio::test]
    async fn biome_stands_down_for_a_project_prettier_and_gated_engines_are_skipped() {
        let project = tempfile::tempdir().unwrap();
        let path_dir = tempfile::tempdir().unwrap();
        write(path_dir.path(), &bin("biome"), "x");
        write(path_dir.path(), &bin("dprint"), "x");
        write(project.path(), &format!("node_modules/.bin/{}", bin("prettier")), "x");
        let r = resolve_engines(&Processes::for_tests(), project.path(), opts(&["biome", "prettier", "dprint"], path_dir.path())).await;
        let by = |id: &str| r.engines.iter().find(|e| e.id == id).unwrap();
        assert_eq!(by("biome").skipped.as_deref(), Some("project uses prettier"));
        assert_eq!(by("dprint").skipped.as_deref(), Some("no project config for this engine"));
        assert_eq!(runnable_engines(&r.engines).iter().map(|e| e.id.as_str()).collect::<Vec<_>>(), ["prettier"]);
    }
}

/// The directory an engine runs in: its configured `cwd`, else the project. Toolchain proxies
/// (rustup) pick the version by directory, so a probe anywhere else can name another binary.
pub fn engine_dir<'a>(engine: &'a Resolved, project: &'a Path) -> &'a Path {
    engine.cwd.as_deref().map_or(project, Path::new)
}

/// Version of a host-provided managed module (PSScriptAnalyzer under pwsh/powershell), asked in
/// `cwd`. Spawns a PowerShell host, so callers on a polled path must cache it.
pub async fn probe_host_managed_module(processes: &Processes, engine: &Resolved, cwd: &Path, cancel: Option<&CancellationToken>) -> String {
    let Some(version_args) = engine_entry(&engine.id).and_then(|e| e.version_args.clone()) else { return String::new() };
    // The host is asked the way the engine will be run: after the arguments the project configured for it.
    let args: Vec<String> = engine.args.iter().cloned().chain(version_args).collect();
    let mut options = RunOptions::new(cwd);
    options.timeout = VERSION_PROBE_TIMEOUT;
    options.cancel = cancel;
    let result = processes.run(&engine.command, &args, options).await;
    if result.code == 0 && result.error.is_empty() { parse_dotted(&result.stdout) } else { String::new() }
}

/// The engine's own `--version` answer where it will run. A probe that fails has no version: the
/// first number of a usage or error text is not one.
async fn probe_version(processes: &Processes, engine: &Resolved, cwd: &Path, cancel: Option<&CancellationToken>) -> String {
    let defaults = vec!["--version".to_owned()];
    let version_args = engine_entry(&engine.id).and_then(|e| e.version_args.clone()).unwrap_or(defaults);
    let args: Vec<String> = engine.args.iter().cloned().chain(version_args).collect();
    let mut options = RunOptions::new(engine_dir(engine, cwd));
    options.timeout = VERSION_PROBE_TIMEOUT;
    options.cancel = cancel;
    let result = processes.run(&engine.command, &args, options).await;
    if result.code != 0 || !result.error.is_empty() {
        return String::new();
    }
    parse_version_text(&format!("{}\n{}", result.stdout, result.stderr))
}
/// Resolves every engine that can touch the requested languages. With neither `languages` nor
/// `engine_ids` there is nothing to resolve: a scope that holds no tracked file of a known
/// language must not probe the whole catalog.
pub async fn resolve_engines(processes: &Processes, cwd: &Path, options: ResolveOptions) -> Resolution {
    let config = read_tidy_config(processes.durability(), cwd).await;
    let env_downloads = options.env.as_ref().and_then(|e| e.get("MIXDOG_TIDY_DOWNLOADS").cloned()).or_else(|| std::env::var("MIXDOG_TIDY_DOWNLOADS").ok());
    let policy = resolve_download_policy(&config, env_downloads.as_deref());
    let manifest = options.manifest.clone().unwrap_or_else(read_engines_manifest);
    let requested: Vec<&'static EngineEntry> = if !options.engine_ids.is_empty() {
        options.engine_ids.iter().filter_map(|id| engine_entry(id)).collect()
    } else if !options.languages.is_empty() {
        engines_for_languages(&options.languages)
    } else {
        Vec::new()
    };
    let unknown: Vec<String> = options.engine_ids.iter().filter(|id| engine_entry(id).is_none()).cloned().collect();
    // One listing per PATH dir for the whole batch.
    let index = Arc::new(PathIndex::new(options.env.as_ref()));
    let mut resolved = Vec::new();
    for entry in requested {
        let mut r = resolve_one(processes, cwd, entry, &config, options.env.as_ref(), (&manifest, &options.plugin_data), &index).await;
        let runs_in = engine_dir(&r, cwd).to_owned();
        match project_config_file_for(processes.durability(), cwd, &runs_in, entry).await {
            Ok(file) => r.config_file = file,
            Err(why) => {
                r.unavailable.get_or_insert(why);
            }
        }
        if let (true, Some(file)) = (entry.id == "dprint", r.config_file.clone()) {
            let path = cwd.join(file);
            if let Ok(claimed) = on_lane(processes.durability(), move || dprint_languages_blocking(&path, 0)).await {
                r.languages.retain(|l| claimed.contains(l));
            }
        }
        if entry.requires_config && r.config_file.is_none() && r.source != "project-config" && r.unavailable.is_none() {
            r.skipped = Some("no project config for this engine".into());
        }
        r.toolchain = entry.toolchain;
        resolved.push(r);
    }
    stand_down_for_chosen_project_engines(&mut resolved, &policy.downloads);
    refine_managed_modules(processes, cwd, &mut resolved, options.host_module_probe.as_ref(), options.cancel.as_ref()).await;
    if options.probe_versions {
        probe_versions(processes, cwd, &mut resolved, options.cancel.as_ref()).await;
    }
    Resolution { engines: resolved, policy, config, unknown_engines: unknown }
}
fn stand_down_for_chosen_project_engines(resolved: &mut [Resolved], downloads_policy: &str) {
    let downloadable = |r: &Resolved| r.missing && r.installable && downloads_policy != "never" && r.skipped.is_none() && r.unavailable.is_none();
    let chosen: Vec<(String, Vec<String>, bool)> = resolved
        .iter()
        .filter(|r| r.runnable() || downloadable(r))
        .filter(|r| {
            matches!(r.source.as_str(), "project-local" | "project-config")
                || (r.config_file.is_some() && engine_entry(&r.id).is_some_and(|e| e.requires_config))
        })
        .map(|r| (r.id.clone(), r.languages.clone(), r.runnable()))
        .collect();
    for engine in resolved.iter_mut() {
        let Some(entry) = engine_entry(&engine.id) else { continue };
        let suppressors: Vec<&(String, Vec<String>, bool)> = chosen
            .iter()
            .filter(|(id, _, runs)| entry.suppressed_by.contains(id) && (*runs || engine.missing))
            .filter(|(_, langs, _)| engine.languages.iter().any(|l| langs.contains(l)))
            .collect();
        if suppressors.is_empty() || engine.unavailable.is_some() {
            continue;
        }
        let names: Vec<String> = suppressors.iter().map(|(id, _, _)| id.clone()).collect();
        let kept: Vec<String> = engine.languages.iter().filter(|l| !suppressors.iter().any(|(_, langs, _)| langs.contains(l))).cloned().collect();
        if kept.is_empty() {
            engine.skipped = Some(format!("project uses {}", names.join(" + ")));
        } else {
            engine.languages = kept;
        }
        engine.suppressed_by = names;
    }
}

async fn probe_versions(processes: &Processes, cwd: &Path, resolved: &mut [Resolved], cancel: Option<&CancellationToken>) {
    let runnable: Vec<(usize, Resolved)> = resolved.iter().cloned().enumerate().filter(|(_, e)| !e.missing && !e.command.is_empty()).collect();
    let versions = map_limit(runnable.clone(), 4, |(_, e)| async move {
        if e.version.is_empty() { probe_version(processes, &e, cwd, cancel).await } else { e.version.clone() }
    })
    .await;
    for ((index, _), version) in runnable.iter().zip(versions) {
        if !version.is_empty() {
            resolved[*index].version = version;
        }
    }
}

async fn refine_managed_modules(
    processes: &Processes,
    cwd: &Path,
    engines: &mut [Resolved],
    probe: Option<&HostModuleProbe>,
    cancel: Option<&CancellationToken>,
) {
    let candidates: Vec<(usize, Resolved)> =
        engines.iter().cloned().enumerate().filter(|(_, e)| engine_entry(&e.id).is_some_and(|c| c.managed_module) && !e.command.is_empty()).collect();
    if candidates.is_empty() {
        return;
    }
    let versions = map_limit(candidates.clone(), 4, |(_, e)| {
        let probe = probe.cloned();
        let cancel = cancel.cloned();
        async move {
            match probe {
                Some(p) => p(e).await,
                None => probe_host_managed_module(processes, &e, engine_dir(&e, cwd), cancel.as_ref()).await,
            }
        }
    })
    .await;
    for ((index, _), version) in candidates.iter().zip(versions) {
        if version.is_empty() {
            continue;
        }
        let e = &mut engines[*index];
        e.source = "path".into();
        e.version = version;
        e.path = e.command.clone();
        e.module_path = None;
        e.missing = false;
        e.installable = false;
    }
}
