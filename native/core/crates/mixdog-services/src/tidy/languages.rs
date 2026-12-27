//! Language registry for the tidy multiplexer. `CODE_LANGUAGE_EXTENSIONS` mirrors `lang_for` in
//! `native/mixdog-graph/src/lang.rs`, so a file the code graph calls `typescript` is the same
//! language here: the structural adapter passes rule packs to that binary and both sides must
//! agree on the id. The aux table adds the config/markup languages formatters know and the graph
//! never parses.

use std::collections::HashMap;
use std::path::{Component, Path};

use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::lane::on_lane;

use super::process::{Processes, RunOptions};

pub const CODE_LANGUAGE_EXTENSIONS: &[(&str, &[&str])] = &[
    ("javascript", &["js", "mjs", "cjs", "jsx"]),
    ("typescript", &["ts", "tsx", "mts", "cts"]),
    ("python", &["py", "pyi"]),
    ("go", &["go"]),
    ("rust", &["rs"]),
    ("java", &["java"]),
    ("kotlin", &["kt", "kts"]),
    ("csharp", &["cs"]),
    ("ruby", &["rb"]),
    ("php", &["php"]),
    ("swift", &["swift"]),
    ("c", &["c", "h"]),
    ("cpp", &["cpp", "cc", "cxx", "hpp", "hxx", "hh"]),
    ("scala", &["scala", "sc"]),
    ("bash", &["sh", "bash", "zsh"]),
    ("lua", &["lua"]),
    ("dart", &["dart"]),
    ("objc", &["m", "mm"]),
    ("elixir", &["ex", "exs"]),
    ("zig", &["zig"]),
    ("r", &["r"]),
    // Extraction languages the graph parses; no formatter/linter ships for them.
    ("solidity", &["sol"]),
    ("haskell", &["hs"]),
    ("hcl", &["tf", "hcl"]),
];

pub const AUX_LANGUAGE_EXTENSIONS: &[(&str, &[&str])] = &[
    ("powershell", &["ps1", "psm1", "psd1"]),
    ("json", &["json", "jsonc"]),
    ("yaml", &["yml", "yaml"]),
    ("markdown", &["md", "markdown"]),
    ("toml", &["toml"]),
    ("css", &["css", "scss", "less"]),
    ("html", &["html", "htm"]),
];

/// Lower-case extension of a path without its dot; empty when it has none.
fn extension_of(file_path: &str) -> String {
    Path::new(file_path).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Language id for a path, or empty when the extension is not in the registry.
pub fn language_for_path(file_path: &str) -> String {
    let ext = extension_of(file_path);
    if ext.is_empty() {
        return String::new();
    }
    // First declaration wins: `tsx` is typescript, as lang.rs has it.
    CODE_LANGUAGE_EXTENSIONS
        .iter()
        .chain(AUX_LANGUAGE_EXTENSIONS)
        .find(|(_, exts)| exts.contains(&ext.as_str()))
        .map(|(l, _)| (*l).to_owned())
        .unwrap_or_default()
}

/// Whether `id` names a language tidy knows: the static registry, or one the graph binary reports.
pub fn is_known_language(id: &str, graph: Option<&GraphLangs>) -> bool {
    CODE_LANGUAGE_EXTENSIONS.iter().chain(AUX_LANGUAGE_EXTENSIONS).any(|(l, _)| *l == id) || graph.is_some_and(|g| g.ids.iter().any(|l| l == id))
}

/// The graph binary's `--langs` capability table.
#[derive(Debug, Clone, Default)]
pub struct GraphLangs {
    pub extensions: HashMap<String, String>,
    pub ids: Vec<String>,
    pub scannable: Vec<String>,
}

pub fn language_with(file_path: &str, extensions: Option<&HashMap<String, String>>) -> String {
    let ext = extension_of(file_path);
    if let Some(from_graph) = extensions.and_then(|m| m.get(&ext)).filter(|_| !ext.is_empty()) {
        return from_graph.clone();
    }
    language_for_path(file_path)
}

/// Forward-slash path without a leading `./`.
pub fn normalize_rel(value: &str) -> String {
    let v = value.replace('\\', "/");
    v.strip_prefix("./").unwrap_or(&v).to_owned()
}

/// A path is in scope when it equals, or sits under, one of the requested paths. An empty scope
/// list means everything.
pub fn within_scope(rel: &str, scopes: &[String]) -> bool {
    if scopes.is_empty() {
        return true;
    }
    let path = normalize_rel(rel);
    scopes.iter().any(|scope| {
        let base = normalize_rel(scope);
        let base = base.trim_end_matches('/');
        base.is_empty() || base == "." || path == base || path.starts_with(&format!("{base}/"))
    })
}

/// Parses `mixdog-graph <cwd> --langs`: `{"languages":[{"id","extensions":[…],"scan","extract"}]}`
/// (or the rows as JSON lines). `None` when nothing parses, so the caller falls back to the static
/// registry.
pub fn parse_graph_langs(stdout: &str) -> Option<GraphLangs> {
    let text = mixdog_js::js_trim(stdout);
    if text.is_empty() {
        return None;
    }
    let rows: Vec<Value> = match serde_json::from_str::<Value>(text) {
        Ok(whole) => [Some(&whole), whole.get("languages"), whole.get("langs")].into_iter().flatten().find_map(|v| v.as_array().cloned())?,
        Err(_) => text.lines().map(mixdog_js::js_trim).filter(|l| !l.is_empty()).map(|l| serde_json::from_str::<Value>(l).ok()).collect::<Option<Vec<_>>>()?,
    };
    if rows.is_empty() {
        return None;
    }
    let mut langs = GraphLangs::default();
    for row in rows {
        let obj = row.as_object()?;
        let id = ["id", "lang", "language"].iter().find_map(|k| obj.get(*k).and_then(Value::as_str)).map(mixdog_js::js_trim).unwrap_or("").to_owned();
        let Some(exts) = obj.get("extensions").and_then(Value::as_array) else { continue };
        if id.is_empty() {
            continue;
        }
        langs.ids.push(id.clone());
        if obj.get("scan") != Some(&Value::Bool(false)) {
            langs.scannable.push(id.clone());
        }
        for raw in exts {
            let ext = raw.as_str().unwrap_or("").trim_start_matches('.').to_lowercase();
            // First declaration wins: the binary lists `tsx` twice and typescript is the id lang.rs uses.
            if !ext.is_empty() {
                langs.extensions.entry(ext).or_insert_with(|| id.clone());
            }
        }
    }
    (!langs.extensions.is_empty()).then_some(langs)
}

#[derive(Debug)]
pub struct Detected {
    /// `(language, files)` sorted by count then id.
    pub languages: Vec<(String, usize)>,
    pub files: Vec<String>,
    /// Listed files that are symbolic links.
    pub links: Vec<String>,
    /// `(path, reason)` for each requested path that yields no file of a known language.
    pub empty_paths: Vec<(String, String)>,
    pub source: &'static str,
    pub extensions: Option<HashMap<String, String>>,
    /// Listed files of a known language the caller's language filter left out.
    pub filtered_out: usize,
}

/// Files of the requested languages, in scope order, classified with the same table detection used.
pub fn files_for_languages(files: &[String], languages: &[String], extensions: Option<&HashMap<String, String>>) -> Vec<String> {
    if languages.is_empty() {
        return Vec::new();
    }
    files.iter().filter(|f| languages.contains(&language_with(f, extensions))).cloned().collect()
}

/// What `git ls-files` listed under the requested paths, checked against the working tree.
#[derive(Debug, Default, PartialEq)]
pub struct Listing {
    /// Entries that are files on disk (a symbolic link to a file included).
    pub files: Vec<String>,
    /// The entries of `files` that are symbolic links.
    pub links: Vec<String>,
    /// Entries that are directories: git lists a nested repository or a submodule as one entry.
    pub directories: Vec<String>,
}

fn listing_failure(cwd: &Path, result: &super::process::ProcessResult) -> String {
    let stderr = mixdog_js::js_trim(&result.stderr);
    if stderr.contains("not a git repository") {
        return format!("{} is not a git repository: tidy takes its files from git ls-files", cwd.display());
    }
    let why = if !result.error.is_empty() {
        result.error.clone()
    } else if !stderr.is_empty() {
        mixdog_js::slice_utf16(stderr, 400)
    } else {
        format!("it exited {}", result.code)
    };
    format!("git ls-files failed, so there is no file list: {why}")
}

/// Whether a metadata error means nothing is there.
fn absent(e: &std::io::Error) -> bool {
    matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory)
}

/// Sorts listed entries by what the working tree holds. An index entry whose file was deleted (or
/// a link to nothing) is not a file and is dropped; any other failure to look fails the listing.
/// Blocking: a lane job's body.
#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn classify_entries(cwd: &Path, entries: Vec<String>) -> Result<Listing, String> {
    let mut listing = Listing::default();
    let failed = |entry: &str, e: std::io::Error| format!("the listed file {entry} could not be checked on disk: {e}");
    for entry in entries {
        // `--others` names an untracked nested repository with a trailing slash.
        if let Some(dir) = entry.strip_suffix('/') {
            listing.directories.push(dir.to_owned());
            continue;
        }
        let full = cwd.join(&entry);
        let meta = match std::fs::symlink_metadata(&full) {
            Ok(meta) => meta,
            Err(e) if absent(&e) => continue,
            Err(e) => return Err(failed(&entry, e)),
        };
        if meta.is_dir() {
            listing.directories.push(entry);
        } else if meta.file_type().is_symlink() {
            match std::fs::metadata(&full) {
                Ok(target) if target.is_file() => {
                    listing.links.push(entry.clone());
                    listing.files.push(entry);
                }
                Ok(_) => {}
                Err(e) if absent(&e) => {}
                Err(e) => return Err(failed(&entry, e)),
            }
        } else {
            listing.files.push(entry);
        }
    }
    Ok(listing)
}

/// The requested paths in the letter case the disk uses (Windows matches names in any case,
/// git does not), so a path typed in another case lists its files. Each name is taken from the
/// listing of the directory it is in, so a link is spelled as the link is, not as what it points
/// to; a name no listing has stays as given. Blocking: a lane job's body.
#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn disk_case(cwd: &Path, paths: Vec<String>) -> Vec<String> {
    let spelled = |dir: &Path, name: &str| {
        let names: Vec<String> =
            std::fs::read_dir(dir).map(|entries| entries.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
        if names.iter().any(|n| n == name) {
            return name.to_owned();
        }
        names.into_iter().find(|n| n.to_lowercase() == name.to_lowercase()).unwrap_or_else(|| name.to_owned())
    };
    let on_disk = |path: String| {
        let mut parts: Vec<String> = Vec::new();
        for name in normalize_rel(&path).split('/').filter(|name| !name.is_empty()) {
            let dir = parts.iter().fold(cwd.to_owned(), |dir, part| dir.join(part));
            parts.push(if name == "." || name == ".." { name.to_owned() } else { spelled(&dir, name) });
        }
        if parts.is_empty() { path } else { parts.join("/") }
    };
    paths.into_iter().map(on_disk).collect()
}

/// [`disk_case`] on Windows; elsewhere paths are already exact.
pub async fn requested_paths_on_disk(processes: &Processes, cwd: &Path, paths: &[String]) -> Result<Vec<String>, String> {
    if !cfg!(windows) {
        return Ok(paths.to_vec());
    }
    let (root, owned) = (cwd.to_owned(), paths.to_vec());
    on_lane(processes.durability(), move || disk_case(&root, owned))
        .await
        .map_err(|_| "the requested paths could not be checked on disk: their lane did not run the check".to_owned())
}

/// git-tracked (and untracked, non-ignored) files under `cwd`, filtered to the scope paths. The
/// listing is the only source of files, so a git that cannot answer is an error, never an empty set.
pub async fn list_scoped_files(processes: &Processes, cwd: &Path, paths: &[String], cancel: Option<&CancellationToken>) -> Result<Listing, String> {
    let Some(git) = processes.which("git", None).await else { return Err("git is not installed: tidy takes its files from git ls-files".into()) };
    let mut args: Vec<String> = ["-c", "core.quotepath=false", "--literal-pathspecs", "ls-files", "--cached", "--others", "--exclude-standard", "-z", "--"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    args.extend(paths.iter().cloned());
    let mut options = RunOptions::new(cwd);
    options.cancel = cancel;
    options.timeout = std::time::Duration::from_secs(20);
    // A large repository lists more than the engine capture limit; the listing is never cut.
    options.max_capture = usize::MAX;
    // `listing_failure` reads git's words.
    let english = HashMap::from([("LANGUAGE".to_owned(), "en".to_owned())]);
    options.env = Some(&english);
    options.inherit_env = true;
    let result = processes.run(&git.to_string_lossy(), &args, options).await;
    if result.code != 0 || !result.error.is_empty() {
        return Err(listing_failure(cwd, &result));
    }
    let mut entries: Vec<String> = result.stdout.split('\0').map(normalize_rel).filter(|f| !f.is_empty() && within_scope(f, paths)).collect();
    // Untracked entries come first and a conflicted file once per stage.
    entries.sort();
    entries.dedup();
    let root = cwd.to_owned();
    on_lane(processes.durability(), move || classify_entries(&root, entries))
        .await
        .map_err(|_| "the listed files could not be checked on disk: their lane did not run the check".to_owned())?
}

/// `path` relative to `root` with forward slashes; components compare case-insensitively on
/// Windows, where `c:\proj\src` sits under `C:\Proj`. `None` when `path` is not under `root`.
pub fn project_relative(root: &Path, path: &Path) -> Option<String> {
    let key = |c: &Component| {
        let s = c.as_os_str().to_string_lossy();
        if cfg!(windows) { s.to_lowercase() } else { s.into_owned() }
    };
    let mut rest = path.components().filter(|c| *c != Component::CurDir);
    for r in root.components().filter(|c| *c != Component::CurDir) {
        if key(&rest.next()?) != key(&r) {
            return None;
        }
    }
    let parts: Vec<Component> = rest.collect();
    if parts.contains(&Component::ParentDir) {
        return None;
    }
    Some(parts.iter().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/"))
}

/// Why a requested path yields no file, as far as the tree can tell. Blocking: a lane job's body.
#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn empty_path_reason(cwd: &Path, path: &str, listing: &Listing, listed: usize, filtered: bool) -> String {
    let scope = [path.to_owned()];
    if let Some(dir) = listing.directories.iter().find(|d| within_scope(d, &scope)) {
        return format!("{dir} is a nested repository or submodule: git lists it as one entry, not the files inside it");
    }
    let rel = normalize_rel(path);
    let parts: Vec<&str> = rel.trim_end_matches('/').split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    if let Some(n) = (1..=parts.len()).find(|n| cwd.join(parts[..*n].join("/")).join(".git").exists()) {
        return format!("{} is a nested repository or submodule: git lists none of the files inside it", parts[..n].join("/"));
    }
    match (listed, filtered) {
        (0, _) => "nothing is listed there: git has no tracked or non-ignored untracked file under it".to_owned(),
        (n, true) => format!("none of its {n} listed file(s) is of the requested languages"),
        (n, false) => format!("none of its {n} listed file(s) is of a language tidy handles"),
    }
}

/// `(language, files)` of the files with a known language, most files first, ties by id.
fn language_counts(files: &[String], language_of: &impl Fn(&str) -> String) -> Vec<(String, usize)> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for rel in files {
        let language = language_of(rel);
        if language.is_empty() {
            continue;
        }
        match counts.iter_mut().find(|(l, _)| *l == language) {
            Some((_, n)) => *n += 1,
            None => counts.push((language, 1)),
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| mixdog_js::locale_compare(&a.0, &b.0)));
    counts
}

/// `(path, reason)` for each requested path holding no file of a known (and requested) language.
async fn empty_path_reasons(
    processes: &Processes,
    cwd: &Path,
    paths: &[String],
    filtered: &[String],
    language_filter: &[String],
    listing: Listing,
    language_of: &impl Fn(&str) -> String,
) -> Result<Vec<(String, String)>, String> {
    let empty: Vec<(String, usize)> = paths
        .iter()
        .filter(|p| !filtered.iter().any(|f| !language_of(f).is_empty() && within_scope(f, std::slice::from_ref(*p))))
        .map(|p| (p.clone(), listing.files.iter().filter(|f| within_scope(f, std::slice::from_ref(p))).count()))
        .collect();
    if empty.is_empty() {
        return Ok(Vec::new());
    }
    let (root, filter) = (cwd.to_owned(), !language_filter.is_empty());
    on_lane(processes.durability(), move || {
        empty
            .into_iter()
            .map(|(p, n)| {
                let why = empty_path_reason(&root, &p, &listing, n, filter);
                (p, why)
            })
            .collect()
    })
    .await
    .map_err(|_| "the requested paths that yield no file could not be examined: their lane did not run the check".to_owned())
}

/// Detects the languages present in `cwd`. Files come from git (they scope every engine run) and
/// map to languages by extension: the graph binary's table wins when available, with the static
/// registry covering formatter-only extensions the binary does not parse.
pub async fn detect_languages(
    processes: &Processes,
    cwd: &Path,
    paths: &[String],
    language_filter: &[String],
    graph_langs: Option<&GraphLangs>,
    cancel: Option<&CancellationToken>,
) -> Result<Detected, String> {
    let listing = list_scoped_files(processes, cwd, paths, cancel).await?;
    let extensions = graph_langs.map(|g| &g.extensions);
    let language_of = |rel: &str| language_with(rel, extensions);
    let files = listing.files.clone();
    let known = files.iter().filter(|f| !language_of(f).is_empty()).count();
    let filtered: Vec<String> =
        if language_filter.is_empty() { files } else { files.into_iter().filter(|f| language_filter.contains(&language_of(f))).collect() };
    let filtered_out = known - filtered.iter().filter(|f| !language_of(f).is_empty()).count();
    let counts = language_counts(&filtered, &language_of);
    let links = listing.links.clone();
    let empty_paths = empty_path_reasons(processes, cwd, paths, &filtered, language_filter, listing, &language_of).await?;
    Ok(Detected {
        languages: counts,
        files: filtered,
        links,
        empty_paths,
        source: if extensions.is_some() { "graph-binary" } else { "git" },
        extensions: extensions.cloned(),
        filtered_out,
    })
}
