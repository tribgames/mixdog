//! Engine shadowing: a binary carrying an engine's name that tidy does not run.
//!
//! Nothing here changes resolution; this is the report that stops a caller mistaking a same-named
//! command for the engine that produced the findings. With no project-local Biome, `biome` on PATH
//! or `npx biome` runs whatever the environment provides, while tidy runs the managed Biome. Both
//! answer to the same name, so both paths and versions are reported. A shadow is never an error.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};

use crate::lane::on_lane;

use super::catalog::engine_entry;
use super::process::{Processes, RunOptions, map_limit, which};
use super::resolve::{Resolved, engine_dir, first_existing, parse_version_text};

const NPX_CACHE_DIRS_MAX: usize = 40;
const SHADOW_CAP: usize = 8;

fn same_path(a: &str, b: &str) -> bool {
    let (a, b) = (a.replace('\\', "/"), b.replace('\\', "/"));
    !a.is_empty() && !b.is_empty() && if cfg!(windows) { a.to_lowercase() == b.to_lowercase() } else { a == b }
}

/// npm's `_npx` cache: where `npx <name>` finds a package it already fetched.
fn npx_cache_root(env: &HashMap<String, String>) -> Option<PathBuf> {
    let get = |k: &str| env.get(k).map(|v| mixdog_js::js_trim(v)).filter(|v| !v.is_empty());
    if let Some(configured) = get("npm_config_cache") {
        return Some(Path::new(configured).join("_npx"));
    }
    if cfg!(windows) {
        return get("LOCALAPPDATA").map(|l| Path::new(l).join("npm-cache").join("_npx"));
    }
    get("HOME").map(PathBuf::from).or_else(|| std::env::var_os("HOME").map(PathBuf::from)).map(|h| h.join(".npm").join("_npx"))
}

#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "runs as a durability-lane job")]
fn npx_cache_bin_dirs(env: &HashMap<String, String>) -> Vec<PathBuf> {
    let Some(root) = npx_cache_root(env).filter(|r| r.exists()) else { return Vec::new() };
    let Ok(rd) = std::fs::read_dir(&root) else { return Vec::new() };
    rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).take(NPX_CACHE_DIRS_MAX).map(|e| e.path().join("node_modules").join(".bin")).collect()
}

fn uses_path(engine: &Resolved, candidate: &str) -> bool {
    same_path(&engine.path, candidate) || same_path(&engine.command, candidate)
}

struct Candidate {
    via: &'static str,
    path: String,
}

/// An engine's accepted host names are interchangeable (PSScriptAnalyzer runs under pwsh or
/// powershell), so when one of them is the binary tidy uses, none of them shadows it.
fn candidates_for(entry: &super::catalog::EngineEntry, engine: &Resolved, env: &HashMap<String, String>, npx_dirs: &[PathBuf]) -> Vec<Candidate> {
    let mut found = Vec::new();
    let host_hits: Vec<String> =
        std::iter::once(&entry.bin).chain(entry.alt_bins.iter()).filter_map(|n| which(n, Some(env), None)).map(|p| p.to_string_lossy().into_owned()).collect();
    let used_on_path = host_hits.iter().any(|h| uses_path(engine, h));
    if !used_on_path && let Some(first) = host_hits.first() {
        found.push(Candidate { via: "path", path: first.clone() });
    }
    for dir in npx_dirs {
        if let Some(hit) = first_existing(dir, &entry.bin).map(|p| p.to_string_lossy().into_owned()).filter(|h| !uses_path(engine, h)) {
            found.push(Candidate { via: "npx-cache", path: hit });
        }
    }
    found
}

/// Every shadow candidate as `(engine index, bin, via, path)`, one per engine and path.
fn gather_candidates(engines: &[Resolved], env: &HashMap<String, String>) -> Vec<(usize, String, String, String)> {
    let npx_dirs = npx_cache_bin_dirs(env);
    let mut found: Vec<(usize, String, String, String)> = Vec::new();
    for (at, engine) in engines.iter().enumerate() {
        let Some(entry) = engine_entry(&engine.id).filter(|e| !e.bin.is_empty()) else { continue };
        for c in candidates_for(entry, engine, env, &npx_dirs) {
            if found.iter().any(|f| engines[f.0].id == engine.id && same_path(&f.3, &c.path)) {
                continue;
            }
            found.push((at, entry.bin.clone(), c.via.to_owned(), c.path));
        }
    }
    found
}

/// A shadow's version as the project would see it: proxies such as rustup answer by directory.
async fn probe_binary_version(processes: &Processes, bin: String, cwd: &Path) -> String {
    let mut options = RunOptions::new(cwd);
    options.timeout = Duration::from_secs(5);
    let r = processes.run(&bin, &["--version".to_owned()], options).await;
    if r.code != 0 || !r.error.is_empty() {
        return String::new();
    }
    parse_version_text(&format!("{}\n{}", r.stdout, r.stderr))
}

/// Same-named binaries that are not the engine tidy uses. Missing engines still report shadows:
/// "nothing tidy runs" is exactly when a stray binary of that name gets mistaken for the engine.
/// Versions are asked where each engine runs (`cwd` is the project).
///
/// `Err` when the scan never ran: no rows there would read as "nothing shadows an engine".
pub async fn detect_engine_shadows(processes: &Processes, engines: &[Resolved], env: &HashMap<String, String>, cwd: &Path) -> Result<Vec<Value>, String> {
    // The directory listing and file probes are one lane job; the version spawns stay async.
    let (owned_engines, owned_env) = (engines.to_vec(), env.clone());
    let mut found = on_lane(processes.durability(), move || gather_candidates(&owned_engines, &owned_env))
        .await
        .map_err(|_| "shadow check unavailable: the PATH and npx-cache scan could not be run (its lane did not run it), so this report does not say whether a same-named binary shadows an engine".to_owned())?;
    found.truncate(SHADOW_CAP);
    // Each shadow is asked where its engine runs: a configured `cwd`, else the project.
    let probes: Vec<(String, PathBuf)> = found.iter().map(|f| (f.3.clone(), engine_dir(&engines[f.0], cwd).to_owned())).collect();
    let versions = map_limit(probes, SHADOW_CAP, |(p, dir)| async move { probe_binary_version(processes, p, &dir).await }).await;
    Ok(shadow_rows(engines, &found, versions))
}

/// The report rows for `found`, each with the version its binary answered.
fn shadow_rows(engines: &[Resolved], found: &[(usize, String, String, String)], versions: Vec<String>) -> Vec<Value> {
    found
        .iter()
        .zip(versions)
        .map(|((at, bin, via, path), version)| {
            let (id, engine) = (&engines[*at].id, &engines[*at]);
            let mut e = json!({"source": engine.source});
            if !engine.path.is_empty() {
                e["path"] = json!(engine.path);
            }
            if !engine.version.is_empty() {
                e["version"] = json!(engine.version);
            }
            json!({"id": id, "bin": bin, "via": via, "shadow": {"path": path, "version": version}, "engine": e})
        })
        .collect()
}

fn describe(path: &str, version: &str) -> String {
    if version.is_empty() { format!("{path} (version unknown)") } else { format!("{path} ({version})") }
}

/// One note per shadow, so the confusion is visible without reading `shadows`.
pub fn shadow_note(row: &Value) -> String {
    let route = if row["via"] == "path" { "PATH" } else { "npx cache" };
    let (id, bin) = (row["id"].as_str().unwrap_or(""), row["bin"].as_str().unwrap_or(""));
    let engine = match row.pointer("/engine/path").and_then(Value::as_str) {
        Some(p) => format!(
            "tidy runs {} {}",
            row.pointer("/engine/source").and_then(Value::as_str).unwrap_or(""),
            describe(p, row.pointer("/engine/version").and_then(Value::as_str).unwrap_or(""))
        ),
        None => format!("tidy has no {id} ({})", row.pointer("/engine/source").and_then(Value::as_str).unwrap_or("")),
    };
    format!(
        "{bin} on {route} is {}, not the {id} tidy uses: {engine}; output from that binary says nothing about this report",
        describe(row.pointer("/shadow/path").and_then(Value::as_str).unwrap_or(""), row.pointer("/shadow/version").and_then(Value::as_str).unwrap_or(""))
    )
}
