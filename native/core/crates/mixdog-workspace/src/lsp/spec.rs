//! Which server speaks a language: the built-in table, a project's `.mixdog/lsp.json`, and the executable a spec resolves to.

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;

use serde_json::Value;

use crate::error::WsError;
use crate::error::WsResult;
use crate::pathguard::is_within;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Spec {
    pub id: String,
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub project_candidates: Vec<PathBuf>,
}

fn spec(id: &str, name: &str, command: &str, args: &[&str]) -> Spec {
    Spec { id: id.into(), name: name.into(), command: command.into(), args: args.iter().map(|a| (*a).into()).collect(), project_candidates: Vec::new() }
}

/// `SERVER_BY_LANGUAGE`.
pub fn default_spec(language: &str) -> Option<Spec> {
    let ts = || spec("typescript-language-server", "TypeScript Language Server", "typescript-language-server", &["--stdio"]);
    let clangd = || spec("clangd", "clangd", "clangd", &["--background-index"]);
    Some(match language {
        "typescript" | "javascript" => ts(),
        "python" => Spec {
            project_candidates: vec![PathBuf::from("node_modules").join(".bin").join(if cfg!(windows) {
                "pyright-langserver.cmd"
            } else {
                "pyright-langserver"
            })],
            ..spec("pyright", "Pyright", "pyright-langserver", &["--stdio"])
        },
        "go" => spec("gopls", "gopls", "gopls", &[]),
        "rust" => spec("rust-analyzer", "rust-analyzer", "rust-analyzer", &[]),
        "c" | "cpp" | "objective-c" => clangd(),
        "ruby" => spec("ruby-lsp", "Ruby LSP", "ruby-lsp", &[]),
        _ => return None,
    })
}

pub const DEFAULT_LANGUAGES: &[&str] = &["typescript", "javascript", "python", "go", "rust", "c", "cpp", "objective-c", "ruby"];

/// The wire language for `didOpen`: Monaco has no JSX languages.
pub fn document_language_id(rel_path: &str, language_id: &str) -> String {
    let ext = Path::new(rel_path).extension().map(|e| format!(".{}", e.to_string_lossy().to_lowercase()));
    match (ext.as_deref(), language_id) {
        (Some(".tsx"), "typescript") => "typescriptreact".into(),
        (Some(".jsx"), "javascript") => "javascriptreact".into(),
        _ => language_id.into(),
    }
}

#[allow(clippy::disallowed_methods, reason = "a lane-job body: the manager only calls it through its maintenance lane")]
/// Project servers from `<root>/.mixdog/lsp.json`.
pub(super) fn project_specs(root: &Path) -> WsResult<HashMap<String, Spec>> {
    let path = root.join(".mixdog").join("lsp.json");
    let meta = match std::fs::metadata(&path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(e) => return Err(e.into()),
    };
    if meta.len() > 262_144 {
        return Err(WsError::invalid("LSP configuration is too large."));
    }
    let value: Value = serde_json::from_slice(&std::fs::read(&path)?).map_err(|e| WsError::invalid(e.to_string()))?;
    let raw = value.get("servers").cloned().unwrap_or(Value::Null);
    let rows: Vec<Value> = match raw {
        Value::Array(a) => a,
        Value::Object(map) => map
            .into_iter()
            .map(|(id, server)| {
                let mut server = server.as_object().cloned().unwrap_or_default();
                server.insert("id".into(), Value::String(id));
                Value::Object(server)
            })
            .collect(),
        _ => return Err(WsError::invalid("LSP servers configuration is invalid.")),
    };
    if rows.len() > 64 {
        return Err(WsError::invalid("LSP servers configuration is invalid."));
    }
    let mut by_language = HashMap::new();
    for (index, row) in rows.iter().enumerate() {
        let (built, languages) = parse_server(root, index, row)?;
        for language in languages {
            if !language.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "_+.-".contains(c)) {
                return Err(WsError::invalid(format!("LSP server {} language is invalid.", built.id)));
            }
            if by_language.insert(language.clone(), built.clone()).is_some() {
                return Err(WsError::invalid(format!("LSP language {language} is configured more than once.")));
            }
        }
    }
    Ok(by_language)
}

fn config_text(v: Option<&Value>, name: &str, max: usize) -> WsResult<String> {
    match v.and_then(Value::as_str) {
        Some(s) if !s.trim().is_empty() && s.len() <= max && !s.contains('\0') => Ok(s.trim().to_owned()),
        _ => Err(WsError::invalid(format!("{name} is invalid."))),
    }
}

fn config_list(v: Option<&Value>, name: &str, max: usize, len: usize) -> WsResult<Vec<String>> {
    match v.and_then(Value::as_array) {
        Some(a) if !a.is_empty() && a.len() <= max => a.iter().enumerate().map(|(i, e)| config_text(Some(e), &format!("{name}[{i}]"), len)).collect(),
        _ => Err(WsError::invalid(format!("{name} is invalid."))),
    }
}

/// One `servers` row of the project configuration, and the languages it serves.
fn parse_server(root: &Path, index: usize, row: &Value) -> WsResult<(Spec, Vec<String>)> {
    let Some(server) = row.as_object() else { return Err(WsError::invalid(format!("LSP server {index} is invalid."))) };
    let id = config_text(server.get("id"), &format!("LSP server {index} id"), 128)?;
    if !id.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)) {
        return Err(WsError::invalid(format!("LSP server {index} id is invalid.")));
    }
    let command = config_text(server.get("command"), &format!("LSP server {id} command"), 4096)?;
    let languages: Vec<String> =
        config_list(server.get("languages"), &format!("LSP server {id} languages"), 32, 128)?.into_iter().map(|l| l.to_lowercase()).collect();
    let args = if server.get("args").is_none() { Vec::new() } else { config_list(server.get("args"), &format!("LSP server {id} args"), 64, 4096)? };
    let candidates =
        if server.get("candidates").is_none() { Vec::new() } else { config_list(server.get("candidates"), &format!("LSP server {id} candidates"), 32, 4096)? };
    let mut resolved = Vec::new();
    for candidate in candidates {
        if Path::new(&candidate).is_absolute() {
            return Err(WsError::invalid(format!("LSP server {id} candidate must be project-relative.")));
        }
        let target = crate::pathguard::lexical(&root.join(&candidate));
        if !is_within(root, &target) {
            return Err(WsError::invalid(format!("LSP server {id} candidate escaped the project.")));
        }
        resolved.push(target);
    }
    let name = if server.get("name").is_some() { config_text(server.get("name"), &format!("LSP server {id} name"), 128)? } else { id.clone() };
    Ok((Spec { id, name, command, args, project_candidates: resolved }, languages))
}

fn variants(path: PathBuf) -> Vec<PathBuf> {
    if !cfg!(windows) || path.extension().is_some() {
        return vec![path];
    }
    let mut all: Vec<PathBuf> = ["exe", "cmd", "bat"].iter().map(|e| PathBuf::from(format!("{}.{e}", path.display()))).collect();
    all.push(path);
    all
}

#[allow(clippy::disallowed_methods, reason = "a lane-job body: the manager only calls it through its maintenance lane")]
fn executable(path: &Path) -> bool {
    path.is_file()
}

#[allow(clippy::disallowed_methods, reason = "a lane-job body: the manager only calls it through its maintenance lane")]
pub(super) fn resolve_executable(spec: &Spec, root: &Path) -> Option<PathBuf> {
    let command = spec.command.trim_matches('"');
    let mut candidates: Vec<PathBuf> =
        spec.project_candidates.iter().map(|c| if c.is_absolute() { c.clone() } else { root.join(c) }).flat_map(variants).collect();
    let given = Path::new(command);
    if given.is_absolute() {
        candidates.extend(variants(given.to_path_buf()));
    } else if command.contains('/') || command.contains('\\') {
        let target = crate::pathguard::lexical(&root.join(command));
        if is_within(root, &target) {
            candidates.extend(variants(target));
        }
    } else {
        let bins: &[&[&str]] = if cfg!(windows) {
            &[&["node_modules", ".bin"], &[".venv", "Scripts"], &["venv", "Scripts"]]
        } else {
            &[&["node_modules", ".bin"], &[".venv", "bin"], &["venv", "bin"]]
        };
        for bin in bins {
            let mut dir = root.to_path_buf();
            dir.extend(*bin);
            candidates.extend(variants(dir.join(command)));
        }
    }
    let mut seen = HashSet::new();
    for candidate in candidates {
        if seen.insert(candidate.clone()) && executable(&candidate) {
            return Some(candidate);
        }
    }
    if given.is_absolute() || command.contains('/') || command.contains('\\') {
        return None;
    }
    let extensions: Vec<&str> = if cfg!(windows) && Path::new(command).extension().is_none() { vec![".exe", ".cmd", ".bat", ""] } else { vec![""] };
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .find_map(|dir| extensions.iter().map(|e| dir.join(format!("{command}{e}"))).find(|c| executable(c)))
}
