use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use super::paths::{is_same_or_under, path_join_norm, rel_dir, rel_strip_prefix};

fn strip_jsonc_comments(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(text.len());
    let mut i = 0usize;
    let n = bytes.len();
    let mut in_string: Option<u8> = None;
    while i < n {
        let c = bytes[i];
        if let Some(delim) = in_string {
            if c == b'\\' && i + 1 < n {
                // Keep the escape pair as-is: the quoted value is the payload.
                out.push(c);
                out.push(bytes[i + 1]);
                i += 2;
                continue;
            }
            if c == delim {
                in_string = None;
            }
            out.push(c);
            i += 1;
            continue;
        }
        if c == b'"' || c == b'\'' || c == b'`' {
            in_string = Some(c);
            out.push(c);
            i += 1;
            continue;
        }
        if c == b'/' && i + 1 < n && bytes[i + 1] == b'/' {
            // line comment: replace with spaces until \n, keep \n
            i += 2;
            while i < n && bytes[i] != b'\n' {
                out.push(b' ');
                i += 1;
            }
            continue;
        }
        if c == b'/' && i + 1 < n && bytes[i + 1] == b'*' {
            // block comment: skip until */, keeping newlines
            i += 2;
            while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                if bytes[i] == b'\n' {
                    out.push(b'\n');
                }
                i += 1;
            }
            if i + 1 < n {
                i += 2;
            }
            continue;
        }
        out.push(c);
        i += 1;
    }
    // Input was &str (valid UTF-8) and we only ever emit verbatim bytes from
    // it or ASCII spaces; the result is always valid UTF-8.
    String::from_utf8(out).expect("strip_jsonc_comments preserves UTF-8 invariant")
}

thread_local! {
    static STAMPS: std::cell::RefCell<Option<Vec<InputStamp>>> = const { std::cell::RefCell::new(None) };
    static INPUTS: std::cell::RefCell<Option<Vec<ObservedInput>>> = const { std::cell::RefCell::new(None) };
}

pub(crate) type InputStamp = (PathBuf, Option<(u64, u64)>);

/// The observation actually used by the resolver, not a timestamp proxy for its contents or access.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ObservedInput(PathBuf, Observation);

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Observation {
    Text(Result<[u8; 32], std::io::ErrorKind>),
    IsFile(bool),
    IsDir(bool),
    /// The entries of a directory the manifest walk listed that decide what it finds: the wanted names and, when it
    /// descends, the subdirectories it would enter. Any other file coming or going there is not read.
    Listing {
        names: Vec<String>,
        descend: bool,
        digest: Result<[u8; 32], std::io::ErrorKind>,
    },
}

fn err_kind_to_u8(kind: std::io::ErrorKind) -> u8 {
    use std::io::ErrorKind;
    match kind {
        ErrorKind::NotFound => 1,
        ErrorKind::PermissionDenied => 2,
        ErrorKind::NotADirectory => 3,
        ErrorKind::IsADirectory => 4,
        ErrorKind::InvalidInput => 5,
        ErrorKind::InvalidData => 6,
        _ => 255,
    }
}

fn u8_to_err_kind(code: u8) -> std::io::ErrorKind {
    use std::io::ErrorKind;
    match code {
        1 => ErrorKind::NotFound,
        2 => ErrorKind::PermissionDenied,
        3 => ErrorKind::NotADirectory,
        4 => ErrorKind::IsADirectory,
        5 => ErrorKind::InvalidInput,
        6 => ErrorKind::InvalidData,
        _ => ErrorKind::Other,
    }
}

impl ObservedInput {
    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn is_current(&self) -> bool {
        let path = &self.0;
        match &self.1 {
            Observation::Text(digest) => text_digest(&fs::read_to_string(path)) == *digest,
            Observation::IsFile(is_file) => path.is_file() == *is_file,
            Observation::IsDir(is_dir) => path.is_dir() == *is_dir,
            Observation::Listing { names, descend, digest } => listing_digest(&dir_entries(path), names, *descend) == *digest,
        }
    }

    /// Compact binary encoding for persisting resolver observations across restarts.
    pub fn encode(&self, out: &mut Vec<u8>) {
        let path_bytes = self.0.to_string_lossy();
        let bytes = path_bytes.as_bytes();
        out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        out.extend_from_slice(bytes);
        match &self.1 {
            Observation::Text(Ok(digest)) => {
                out.push(0);
                out.extend_from_slice(digest);
            }
            Observation::Text(Err(kind)) => {
                out.push(1);
                out.push(err_kind_to_u8(*kind));
            }
            Observation::IsFile(v) => {
                out.push(2);
                out.push(u8::from(*v));
            }
            Observation::IsDir(v) => {
                out.push(3);
                out.push(u8::from(*v));
            }
            Observation::Listing { names, descend, digest } => {
                out.push(if digest.is_ok() { 6 } else { 7 });
                out.push(u8::from(*descend));
                out.extend_from_slice(&(names.len() as u32).to_le_bytes());
                for name in names {
                    out.extend_from_slice(&(name.len() as u32).to_le_bytes());
                    out.extend_from_slice(name.as_bytes());
                }
                match digest {
                    Ok(digest) => out.extend_from_slice(digest),
                    Err(kind) => out.push(err_kind_to_u8(*kind)),
                }
            }
        }
    }

    /// Decodes one observation from `cursor`; returns `None` on malformed bytes.
    pub fn decode(bytes: &[u8], cursor: &mut usize) -> Option<Self> {
        let len = u32::from_le_bytes(bytes.get(*cursor..*cursor + 4)?.try_into().ok()?) as usize;
        *cursor += 4;
        let path = std::str::from_utf8(bytes.get(*cursor..*cursor + len)?).ok()?;
        *cursor += len;
        let tag = *bytes.get(*cursor)?;
        *cursor += 1;
        let obs = match tag {
            0 => {
                let digest: [u8; 32] = bytes.get(*cursor..*cursor + 32)?.try_into().ok()?;
                *cursor += 32;
                Observation::Text(Ok(digest))
            }
            1 => {
                let code = *bytes.get(*cursor)?;
                *cursor += 1;
                Observation::Text(Err(u8_to_err_kind(code)))
            }
            2 => {
                let v = *bytes.get(*cursor)?;
                *cursor += 1;
                Observation::IsFile(v != 0)
            }
            3 => {
                let v = *bytes.get(*cursor)?;
                *cursor += 1;
                Observation::IsDir(v != 0)
            }
            6 | 7 => {
                let descend = *bytes.get(*cursor)? != 0;
                *cursor += 1;
                let count = u32::from_le_bytes(bytes.get(*cursor..*cursor + 4)?.try_into().ok()?) as usize;
                *cursor += 4;
                let mut names = Vec::new();
                for _ in 0..count {
                    let len = u32::from_le_bytes(bytes.get(*cursor..*cursor + 4)?.try_into().ok()?) as usize;
                    *cursor += 4;
                    names.push(std::str::from_utf8(bytes.get(*cursor..*cursor + len)?).ok()?.to_owned());
                    *cursor += len;
                }
                let digest = if tag == 6 {
                    let digest: [u8; 32] = bytes.get(*cursor..*cursor + 32)?.try_into().ok()?;
                    *cursor += 32;
                    Ok(digest)
                } else {
                    let code = *bytes.get(*cursor)?;
                    *cursor += 1;
                    Err(u8_to_err_kind(code))
                };
                Observation::Listing { names, descend, digest }
            }
            _ => return None,
        };
        Some(ObservedInput(PathBuf::from(path), obs))
    }
}

fn text_digest(text: &std::io::Result<String>) -> Result<[u8; 32], std::io::ErrorKind> {
    use sha2::{Digest, Sha256};
    text.as_ref().map(|text| Sha256::digest(text.as_bytes()).into()).map_err(std::io::Error::kind)
}

fn listing_digest(entries: &std::io::Result<Vec<fs::DirEntry>>, names: &[impl AsRef<str>], descend: bool) -> Result<[u8; 32], std::io::ErrorKind> {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    for entry in entries.as_ref().map_err(std::io::Error::kind)? {
        let name = entry.file_name();
        let text = name.to_string_lossy();
        let file_type = entry.file_type().ok();
        let wanted = names.iter().any(|wanted| wanted.as_ref() == text);
        let entered = descend && !walk_skips(&text) && file_type.as_ref().is_some_and(|ft| ft.is_dir() || ft.is_symlink());
        if !wanted && !entered {
            continue;
        }
        let bytes = name.as_encoded_bytes();
        let kind: u8 = match file_type {
            Some(ft) if ft.is_dir() => 1,
            Some(ft) if ft.is_file() => 2,
            Some(ft) if ft.is_symlink() => 3,
            _ => 0,
        };
        digest.update([kind]);
        digest.update(bytes.len().to_le_bytes());
        digest.update(bytes);
    }
    Ok(digest.finalize().into())
}

/// Directories the manifest walk never enters.
fn walk_skips(name: &str) -> bool {
    name.starts_with('.') || matches!(name, "node_modules" | "target" | "dist" | "vendor")
}

fn note_input(path: &Path, observe: impl FnOnce() -> Observation) {
    INPUTS.with(|inputs| {
        if let Some(list) = inputs.borrow_mut().as_mut() {
            list.push(ObservedInput(path.to_path_buf(), observe()));
        }
    });
}

fn note_stamp(path: &Path) {
    STAMPS.with(|stamps| {
        if let Some(list) = stamps.borrow_mut().as_mut() {
            let stamp = (|| {
                let meta = fs::metadata(path).ok()?;
                let nanos = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_nanos();
                Some((meta.len(), u64::try_from(nanos).ok()?))
            })();
            list.push((path.to_path_buf(), stamp));
        }
    });
}

pub(crate) fn recording<T>(work: impl FnOnce() -> T) -> (T, Vec<InputStamp>) {
    STAMPS.with(|stamps| *stamps.borrow_mut() = Some(Vec::new()));
    let out = work();
    let stamps = STAMPS.with(|stamps| stamps.borrow_mut().take()).unwrap_or_default();
    (out, stamps)
}

pub(crate) fn observing<T>(work: impl FnOnce() -> T) -> (T, Vec<ObservedInput>) {
    INPUTS.with(|inputs| *inputs.borrow_mut() = Some(Vec::new()));
    let out = work();
    let mut inputs = INPUTS.with(|inputs| inputs.borrow_mut().take()).unwrap_or_default();
    inputs.sort();
    inputs.dedup();
    (out, inputs)
}

fn read_input(path: &Path) -> std::io::Result<String> {
    note_stamp(path);
    let text = fs::read_to_string(path);
    note_input(path, || Observation::Text(text_digest(&text)));
    text
}

fn is_file(path: &Path) -> bool {
    note_stamp(path);
    let is_file = path.is_file();
    note_input(path, || Observation::IsFile(is_file));
    is_file
}

fn is_dir(path: &Path) -> bool {
    note_stamp(path);
    let is_dir = path.is_dir();
    note_input(path, || Observation::IsDir(is_dir));
    is_dir
}

/// Child entries in a fixed order. `fs::read_dir` hands back whatever order
/// the filesystem happens to have, so two manifests competing for the same key
/// would otherwise win arbitrarily — and differently between runs or machines.
fn sorted_dir_entries(dir: &Path, names: &[&str], descend: bool) -> Vec<fs::DirEntry> {
    note_stamp(dir);
    let entries = dir_entries(dir);
    note_input(dir, || Observation::Listing {
        names: names.iter().map(|&name| name.to_owned()).collect(),
        descend,
        digest: listing_digest(&entries, names, descend),
    });
    entries.unwrap_or_default()
}

fn dir_entries(dir: &Path) -> std::io::Result<Vec<fs::DirEntry>> {
    let mut entries: Vec<fs::DirEntry> = fs::read_dir(dir)?.flatten().collect();
    entries.sort_by_key(|entry| entry.file_name());
    Ok(entries)
}

/// Longest key first, then the key itself: a TOTAL order. Length alone leaves
/// equal-length keys tied, which made the winning manifest depend on directory
/// traversal order.
pub(crate) fn by_key_length_desc(left: &str, right: &str) -> std::cmp::Ordering {
    right.len().cmp(&left.len()).then_with(|| left.cmp(right))
}

fn visit_shallow_files(root: &Path, names: &[&str], on_file: impl FnMut(PathBuf, String)) {
    visit_shallow_files_depth(root, 3, names, on_file);
}

fn visit_shallow_files_depth(root: &Path, max_depth: usize, names: &[&str], mut on_file: impl FnMut(PathBuf, String)) {
    fn walk(dir: &Path, rel: &str, depth: usize, names: &[&str], on_file: &mut dyn FnMut(PathBuf, String)) {
        // When `recording()` is active (legacy stamp reporting API), record each probed manifest path.
        if STAMPS.with(|stamps| stamps.borrow().is_some()) {
            for wanted in names {
                note_stamp(&dir.join(wanted));
            }
        }
        // One `sorted_dir_entries` observation covers the wanted names and the subdirectories entered in `dir`, so
        // probing absent names or non-symlink subdirectories needs no separate stat.
        let entries = sorted_dir_entries(dir, names, depth > 0);
        let mut subdirs: Vec<(PathBuf, String)> = Vec::new();
        for entry in entries {
            let name_os = entry.file_name();
            let name = name_os.to_string_lossy();
            let ft = entry.file_type().ok();
            let is_symlink = ft.as_ref().is_some_and(fs::FileType::is_symlink);
            let path = entry.path();
            if names.iter().any(|&wanted| name.as_ref() == wanted) {
                let matched_file = if is_symlink { is_file(&path) } else { ft.as_ref().is_some_and(fs::FileType::is_file) };
                if matched_file {
                    on_file(path, rel.to_string());
                    continue;
                }
            }
            if depth == 0 {
                continue;
            }
            let matched_dir = if is_symlink { is_dir(&path) } else { ft.as_ref().is_some_and(fs::FileType::is_dir) };
            if !matched_dir {
                continue;
            }
            let name_norm = name.replace('\\', "/");
            if walk_skips(&name_norm) {
                continue;
            }
            let child_rel = if rel.is_empty() { name_norm } else { format!("{rel}/{name_norm}") };
            subdirs.push((path, child_rel));
        }
        for (path, child_rel) in subdirs {
            walk(&path, &child_rel, depth - 1, names, on_file);
        }
    }
    walk(root, "", max_depth, names, &mut on_file);
}

fn parse_pubspec_name(text: &str) -> Option<String> {
    for line in text.lines() {
        let t = line.trim();
        let Some(rest) = t.strip_prefix("name:") else {
            continue;
        };
        let name = rest.trim().trim_matches('"').trim_matches('\'');
        if !name.is_empty() && !name.contains(char::is_whitespace) {
            return Some(name.to_string());
        }
    }
    None
}

pub(crate) fn load_dart_packages(root: &Path) -> HashMap<String, String> {
    let mut out = HashMap::new();
    visit_shallow_files_depth(root, 2, &["pubspec.yaml"], |yaml, dir| {
        if let Ok(text) = read_input(&yaml) {
            if let Some(name) = parse_pubspec_name(&text) {
                let lib_dir = if dir.is_empty() { "lib".to_string() } else { format!("{dir}/lib") };
                out.insert(name, lib_dir);
            }
        }
    });
    out
}

fn parse_composer_psr4(text: &str) -> Vec<(String, String)> {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for key in ["autoload", "autoload-dev"] {
        let Some(map) = value.get(key).and_then(|item| item.get("psr-4")).and_then(|item| item.as_object()) else {
            continue;
        };
        for (ns, path) in map {
            let dirs: Vec<String> = match path {
                serde_json::Value::String(s) => vec![s.clone()],
                serde_json::Value::Array(arr) => arr.iter().filter_map(|item| item.as_str().map(String::from)).collect(),
                _ => continue,
            };
            for dir in dirs {
                let dir = dir.replace('\\', "/").trim_start_matches("./").to_string();
                out.push((ns.replace("\\\\", "\\"), dir));
            }
        }
    }
    out
}

pub(crate) fn load_php_psr4(root: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    visit_shallow_files_depth(root, 1, &["composer.json"], |path, base| {
        let Ok(text) = read_input(&path) else {
            return;
        };
        for (ns, dir) in parse_composer_psr4(&text) {
            let joined = if base.is_empty() { dir } else { path_join_norm(&base, &dir) };
            let dir = if joined.is_empty() || joined.ends_with('/') { joined } else { format!("{joined}/") };
            out.push((ns, dir));
        }
    });
    // Longest namespace first, so `resolve_php_use` takes the most specific
    // PSR-4 root and never depends on which composer.json was read first.
    out.sort_by(|left, right| by_key_length_desc(&left.0, &right.0));
    out
}

pub(crate) struct TsConfigScope {
    pub(crate) dir: String,
    pub(crate) base_url: String,
    pub(crate) aliases: Vec<(String, Vec<String>)>,
}

fn parse_tsconfig_raw(text: &str) -> Option<(Option<String>, Option<String>, Vec<(String, Vec<String>)>)> {
    let cleaned = strip_jsonc_comments(text);
    let value: serde_json::Value = serde_json::from_str(&cleaned).ok()?;
    let extends = value.get("extends").and_then(|item| item.as_str()).map(|s| s.to_string());
    let opts = value.get("compilerOptions");
    let base_url = opts.and_then(|item| item.get("baseUrl")).and_then(|item| item.as_str()).map(|s| s.replace('\\', "/"));
    let mut aliases = Vec::new();
    if let Some(paths) = opts.and_then(|item| item.get("paths")).and_then(|item| item.as_object()) {
        for (pattern, targets) in paths {
            let prefix = pattern.trim_end_matches('*').to_string();
            if prefix.is_empty() {
                continue;
            }
            let mapped: Vec<String> = match targets {
                serde_json::Value::String(s) => vec![s.trim_end_matches('*').replace('\\', "/")],
                serde_json::Value::Array(arr) => arr.iter().filter_map(|item| item.as_str()).map(|s| s.trim_end_matches('*').replace('\\', "/")).collect(),
                _ => continue,
            };
            if !mapped.is_empty() {
                aliases.push((prefix, mapped));
            }
        }
    }
    Some((extends, base_url, aliases))
}

pub(crate) fn load_ts_configs(root: &Path) -> Vec<TsConfigScope> {
    let mut out = Vec::new();
    let mut files = Vec::new();
    visit_shallow_files(root, &["tsconfig.json", "jsconfig.json", "tsconfig.base.json"], |path, dir| files.push((dir, path)));
    fn resolve_one(path: &Path, dir: &str, root: &Path, stack: &mut Vec<PathBuf>) -> Option<TsConfigScope> {
        if stack.iter().any(|seen| seen == path) {
            return None;
        }
        let text = read_input(path).ok()?;
        let (extends, base_url, paths) = parse_tsconfig_raw(&text)?;
        stack.push(path.to_path_buf());
        let mut scope = TsConfigScope { dir: dir.to_string(), base_url: base_url.clone().unwrap_or_else(|| ".".to_string()), aliases: paths.clone() };
        if let Some(ext) = extends {
            if !ext.starts_with('@') {
                let file = if ext.ends_with(".json") { ext.clone() } else { format!("{ext}.json") };
                let parent_path = path.parent().unwrap_or(root).join(file);
                let parent_dir =
                    parent_path.strip_prefix(root).ok().and_then(|rel| rel.parent()).map(|p| p.to_string_lossy().replace('\\', "/")).unwrap_or_default();
                if let Some(parent) = resolve_one(&parent_path, &parent_dir, root, stack) {
                    if paths.is_empty() {
                        scope.aliases = parent.aliases;
                        scope.dir = parent.dir;
                        if base_url.is_none() {
                            scope.base_url = parent.base_url;
                        }
                    }
                }
            }
        }
        stack.pop();
        scope.aliases.sort_by(|left, right| by_key_length_desc(&left.0, &right.0));
        Some(scope)
    }
    for (dir, path) in files {
        if let Some(scope) = resolve_one(&path, &dir, root, &mut Vec::new()) {
            if !scope.aliases.is_empty() || scope.base_url != "." {
                out.push(scope);
            }
        }
    }
    out.sort_by(|left, right| by_key_length_desc(&left.dir, &right.dir));
    out
}

pub(crate) struct JsPackage {
    pub(crate) dir: String,
    pub(crate) main: String,
    pub(crate) imports: Vec<(String, String)>,
}

fn parse_js_package(text: &str, dir: String) -> Option<(String, JsPackage)> {
    let cleaned = strip_jsonc_comments(text);
    let value: serde_json::Value = serde_json::from_str(&cleaned).ok()?;
    let name = value.get("name")?.as_str()?.trim();
    if name.is_empty() {
        return None;
    }
    let mut main = value.get("main").and_then(|item| item.as_str()).unwrap_or("").replace('\\', "/");
    if let Some(exports) = value.get("exports") {
        let entry = exports.get(".").or(Some(exports)).and_then(|item| {
            item.as_str()
                .or_else(|| item.get("import").and_then(|v| v.as_str()))
                .or_else(|| item.get("default").and_then(|v| v.as_str()))
                .or_else(|| item.get("require").and_then(|v| v.as_str()))
        });
        if let Some(entry) = entry {
            if main.is_empty() {
                main = entry.trim_start_matches("./").replace('\\', "/");
            }
        }
    }
    Some((name.to_string(), JsPackage { dir, main: main.trim_start_matches("./").to_string(), imports: parse_js_imports_field(&value) }))
}

pub(crate) fn load_js_packages(root: &Path) -> Vec<(String, JsPackage)> {
    let mut out = Vec::new();
    visit_shallow_files(root, &["package.json"], |path, dir| {
        if is_same_or_under(&dir, "node_modules") {
            return;
        }
        if let Ok(text) = read_input(&path) {
            if let Some(entry) = parse_js_package(&text, dir) {
                out.push(entry);
            }
        }
    });
    out.sort_by(|left, right| by_key_length_desc(&left.0, &right.0));
    out
}

fn parse_js_imports_field(value: &serde_json::Value) -> Vec<(String, String)> {
    let Some(map) = value.get("imports").and_then(|item| item.as_object()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for (pattern, target) in map {
        let prefix = pattern.trim_end_matches('*').to_string();
        if prefix.is_empty() {
            continue;
        }
        let mapped = match target {
            serde_json::Value::String(s) => s.trim_end_matches('*').trim_start_matches("./").replace('\\', "/"),
            serde_json::Value::Object(obj) => obj
                .get("import")
                .or_else(|| obj.get("default"))
                .or_else(|| obj.get("require"))
                .and_then(|item| item.as_str())
                .unwrap_or("")
                .trim_end_matches('*')
                .trim_start_matches("./")
                .replace('\\', "/"),
            _ => continue,
        };
        if !mapped.is_empty() {
            out.push((prefix, mapped));
        }
    }
    out.sort_by(|left, right| by_key_length_desc(&left.0, &right.0));
    out
}

#[derive(Default)]
pub(crate) struct RustCrates {
    pub(crate) crate_srcs: Vec<String>,
    /// Rust crate identifier (`-` normalized to `_`) → repo-relative `src` directory.
    pub(crate) crates_by_name: HashMap<String, String>,
}

fn parse_toml_string_field(line: &str, key: &str) -> Option<String> {
    let rest = line.trim().strip_prefix(key)?;
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    let quote = rest.as_bytes().first().copied().filter(|b| matches!(b, b'"' | b'\''))?;
    let after = &rest[1..];
    let end = after.find(quote as char)?;
    let val = after[..end].trim();
    (!val.is_empty()).then(|| val.to_owned())
}

fn parse_cargo_crate(text: &str) -> Option<(String, Option<String>)> {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        Other,
        Package,
        Lib,
    }
    let mut section = Section::Other;
    let mut pkg_name: Option<String> = None;
    let mut lib_name: Option<String> = None;
    let mut lib_path: Option<String> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix('[') {
            let header = rest.split(']').next().unwrap_or("").trim();
            section = match header {
                "package" => Section::Package,
                "lib" => Section::Lib,
                _ => Section::Other,
            };
            continue;
        }
        match section {
            Section::Package => {
                if pkg_name.is_none() {
                    pkg_name = parse_toml_string_field(line, "name");
                }
            }
            Section::Lib => {
                if lib_name.is_none() {
                    lib_name = parse_toml_string_field(line, "name");
                }
                if lib_path.is_none() {
                    lib_path = parse_toml_string_field(line, "path");
                }
            }
            Section::Other => {}
        }
    }
    let name = lib_name.or(pkg_name)?;
    Some((name.replace('-', "_"), lib_path))
}

pub(crate) fn load_rust_crates(root: &Path, file_set: &HashSet<String>) -> RustCrates {
    let mut dirs: Vec<String> = Vec::new();
    visit_shallow_files(root, &["Cargo.toml"], |_, dir| {
        dirs.push(dir);
    });
    // Also discover crates at arbitrary nesting depth (e.g. `native/core/crates/<crate>/Cargo.toml`)
    // directly from indexed `.rs` paths without walking the whole tree.
    for rel in file_set {
        if !rel.ends_with(".rs") {
            continue;
        }
        if let Some(idx) = rel.find("/src/") {
            dirs.push(rel[..idx].to_string());
        } else if rel.starts_with("src/") {
            dirs.push(String::new());
        } else if rel.ends_with("/lib.rs") || rel.ends_with("/main.rs") {
            dirs.push(rel_dir(rel).to_string());
        }
    }
    dirs.sort();
    dirs.dedup();

    let mut out = RustCrates::default();
    for dir in dirs {
        let cargo = if dir.is_empty() { root.join("Cargo.toml") } else { root.join(&dir).join("Cargo.toml") };
        let Ok(text) = read_input(&cargo) else {
            continue;
        };
        let Some((crate_ident, lib_path)) = parse_cargo_crate(&text) else {
            continue;
        };
        let src_dir = match lib_path {
            Some(path) => {
                let norm = path.replace('\\', "/");
                let lib_dir = rel_dir(&norm);
                if lib_dir.is_empty() { dir.clone() } else { path_join_norm(&dir, lib_dir) }
            }
            None => {
                if dir.is_empty() {
                    "src".to_string()
                } else {
                    format!("{dir}/src")
                }
            }
        };
        if !out.crate_srcs.iter().any(|s| s == &src_dir) {
            out.crate_srcs.push(src_dir.clone());
        }
        out.crates_by_name.entry(crate_ident).or_insert(src_dir);
    }
    if !out.crate_srcs.iter().any(|src| src == "src") {
        out.crate_srcs.push("src".to_string());
    }
    out
}

// JS `_parseGoModulePath`: /^\s*module\s+(\S+)\s*$/m.
fn parse_go_module_path(text: &str) -> String {
    for line in text.lines() {
        let t = line.trim_start();
        if let Some(rest) = t.strip_prefix("module") {
            if rest.starts_with(char::is_whitespace) {
                let mut toks = rest.split_whitespace();
                if let Some(tok) = toks.next() {
                    // `\S+\s*$` — exactly one token after `module`.
                    if toks.next().is_none() && !tok.is_empty() {
                        return tok.to_string();
                    }
                }
            }
        }
    }
    String::new()
}

// JS `_findNearestGoModule` in repo-relative space. Walks up from the
// file's directory (inclusive of the repo root "") looking for a go.mod,
// reading + caching the module path of the nearest one found.
fn find_nearest_go_module(rel: &str, root: &Path, cache: &mut HashMap<String, Option<(String, String)>>) -> Option<(String, String)> {
    let mut dir = rel_dir(rel).to_string();
    loop {
        if let Some(cached) = cache.get(&dir) {
            return cached.clone();
        }
        let go_mod = root.join(&dir).join("go.mod");
        if is_file(&go_mod) {
            let module_path = read_input(&go_mod).ok().map(|t| parse_go_module_path(&t)).unwrap_or_default();
            let info = if module_path.is_empty() { None } else { Some((dir.clone(), module_path)) };
            cache.insert(dir.clone(), info.clone());
            return info;
        }
        if dir.is_empty() {
            break;
        }
        dir = super::paths::dirname_str(&dir);
    }
    None
}

// JS goImportPath derivation (code-graph.mjs L2609-2611): join the module
// path with the file dir's offset from the module root.
pub(crate) fn go_import_path(rel: &str, root: &Path, cache: &mut HashMap<String, Option<(String, String)>>) -> String {
    let (module_root, module_path) = match find_nearest_go_module(rel, root, cache) {
        Some(m) => m,
        None => return String::new(),
    };
    let tail = rel_strip_prefix(&module_root, rel_dir(rel));
    let mut parts: Vec<&str> = Vec::new();
    if !module_path.is_empty() {
        parts.push(&module_path);
    }
    if !tail.is_empty() {
        parts.push(&tail);
    }
    let joined = parts.join("/");
    joined.trim_end_matches('/').to_string()
}
