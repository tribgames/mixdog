//! Which project root a call indexes: from its file anchors, its single `file` anchor or the
//! working directory itself — refusing unbounded or ambiguous trees.
#![allow(
    clippy::disallowed_methods,
    reason = "blocking filesystem reads; a call runs on the graph helper's build thread (engine::GraphEngine::query), a write notice resolves where the write was noticed"
)]

use std::path::{Component, Path, PathBuf};

use super::args::Args;

/// A directory holding any of these is a project.
pub(super) const SENTINELS: [&str; 11] =
    ["package.json", ".git", "Cargo.toml", "go.mod", "pyproject.toml", "setup.py", "pom.xml", "build.gradle", "build.gradle.kts", "build.sbt", "Package.swift"];

fn federation_cap_of(raw: Option<&str>) -> usize {
    super::util::positive_leading_int(raw.unwrap_or("")).unwrap_or(8)
}

/// `input` against `base`, with `.`/`..` folded lexically.
pub(super) fn abs_from(base: &Path, input: &str) -> PathBuf {
    let joined = if Path::new(input).is_absolute() { PathBuf::from(input) } else { base.join(input) };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// The one path-key rule for the code graph — manifest keys, root comparisons and exclusions:
/// the workspace's shared key (`mixdog_scm::locks::path_key`: forward slashes, no trailing slash,
/// case-insensitive on Windows) without a verbatim `\\?\` prefix.
pub(super) fn path_key(path: &Path) -> String {
    mixdog_scm::locks::path_key(path).trim_start_matches("//?/").to_owned()
}

fn canonical_key(path: &Path) -> String {
    path_key(&std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf()))
}

/// A test's own tree: the ancestor walk ends at `root` (nothing above it exists to the walk, as under Node's
/// recorder, which mounted its layout as a drive of its own), and `boundaries` stand for home and temp.
#[cfg(test)]
pub(super) struct Layout {
    pub root: PathBuf,
    pub boundaries: Option<Vec<PathBuf>>,
}

#[cfg(test)]
thread_local! {
    pub(super) static LAYOUT: std::cell::RefCell<Option<Layout>> = const { std::cell::RefCell::new(None) };
}

fn has_sentinel(dir: &Path) -> bool {
    SENTINELS.iter().any(|s| dir.join(s).exists())
}

pub(super) fn is_filesystem_root(path: &Path) -> bool {
    path.parent().is_none()
}

pub(super) fn child_project_roots(dir: &Path, cap: usize) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut children: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| e.path())
        .collect();
    children.sort();
    children.into_iter().filter(|c| has_sentinel(c)).take(cap).collect()
}

fn within(root: &Path, candidate: &Path) -> bool {
    candidate.starts_with(root)
}

/// Case-insensitive (on Windows) prefix check using the shared `path_key` rule.
pub(super) fn path_within_root(root: &Path, candidate: &Path) -> bool {
    let (r, c) = (path_key(root), path_key(candidate));
    c == r || c.starts_with(&format!("{r}/"))
}

/// Whether an anchor is a glob. The `?` of a Windows verbatim prefix (`\\?\C:\…`, which `canonicalize` returns) is part
/// of a path, not a wildcard.
pub(super) fn is_wildcard(file: &str) -> bool {
    let path = file.strip_prefix(r"\\?\").or_else(|| file.strip_prefix("//?/")).unwrap_or(file);
    path.contains(['*', '?', '[', ']', '{', '}'])
}

fn basename(path: &Path) -> String {
    path.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned())
}

/// A sentinel-free cwd that holds no project and contains every anchor is its own root.
fn bounded_sentinel_free_root(args: &Args, base: &Path) -> Option<PathBuf> {
    if args.files.is_empty() || forbidden_root(base) {
        return None;
    }
    if !base.is_dir() || !child_project_roots(base, 2).is_empty() {
        return None;
    }
    for file in &args.files {
        if is_wildcard(file) {
            return None;
        }
        let abs = abs_from(base, file);
        if !abs.exists() || !within(base, &abs) {
            return None;
        }
    }
    Some(base.to_path_buf())
}

/// An exact file outside every project is its own directory's bounded root.
fn bounded_exact_file_root(abs_file: &Path) -> Option<PathBuf> {
    let dir = abs_file.parent()?.to_path_buf();
    (dir.is_dir() && !forbidden_root(&dir)).then_some(dir)
}

/// The deepest folder that holds every one of `paths`.
fn common_ancestor(paths: &[PathBuf]) -> Option<PathBuf> {
    let (first, rest) = paths.split_first()?;
    let mut common: Vec<Component<'_>> = first.components().collect();
    for path in rest {
        let shared = common.iter().zip(path.components()).take_while(|(a, b)| **a == *b).count();
        common.truncate(shared);
    }
    (!common.is_empty()).then(|| common.iter().collect())
}

/// Whether `dir` may never be a root: a filesystem root, home or temp itself, or a folder above home or temp that holds
/// no project marker (a guess). A marked folder above them stays the project an ancestor walk from outside them finds.
fn forbidden_root(dir: &Path) -> bool {
    if is_filesystem_root(dir) {
        return true;
    }
    let key = canonical_key(dir);
    let boundaries = user_boundaries();
    boundaries.contains(&key) || (boundaries.iter().any(|b| b.starts_with(&format!("{key}/"))) && !has_sentinel(dir))
}

/// Exact files no project holds: the folder of one of them that holds them all. The indexed tree is then never above a
/// folder an anchor sits in, the bound a lone file outside every project has (its own folder); files whose only common
/// folder is above all of theirs (`/srv/archive` over `team-a/` and `team-b/`) get no root.
fn bounded_exact_file_aggregate_root(args: &Args, base: &Path, stop: bool) -> Option<PathBuf> {
    if args.files.is_empty() || args.files_is_list_string {
        return None;
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    for file in &args.files {
        if is_wildcard(file) {
            return None;
        }
        let abs = abs_from(base, file);
        if !std::fs::metadata(&abs).ok()?.is_file() {
            return None;
        }
        let root = bounded_exact_file_root(&abs)?;
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    if roots.len() == 1 {
        return roots.pop();
    }
    if roots.iter().any(|dir| find_dir_project_root(dir, stop).is_some()) {
        return None;
    }
    let holder = roots.iter().find(|dir| roots.iter().all(|r| within(dir, r)))?;
    child_project_roots(holder, 2).is_empty().then(|| holder.clone())
}

/// A relative anchor that exists nowhere under cwd but in exactly one child project.
fn relocate_under_child_project(args: &Args, base: &Path) -> Option<(PathBuf, Args)> {
    if args.files.is_empty() {
        return None;
    }
    for file in &args.files {
        if is_wildcard(file) || Path::new(file).is_absolute() || abs_from(base, file).exists() {
            return None;
        }
    }
    let holders: Vec<PathBuf> =
        child_project_roots(base, 8).into_iter().filter(|root| root != base).filter(|root| args.files.iter().all(|f| abs_from(root, f).is_file())).collect();
    if holders.len() != 1 {
        return None;
    }
    let root = holders.into_iter().next().filter(|root| !forbidden_root(root))?;
    let mut next = args.clone();
    next.files = args.files.iter().map(|f| abs_from(&root, f).to_string_lossy().into_owned()).collect();
    Some((root, next))
}

pub(super) enum FileAnchor {
    /// The call answers with this text.
    Error(String),
    /// Re-home the call to this root (`None` keeps the cwd).
    Root(Option<PathBuf>),
}

/// `CODE_GRAPH_DISCOVERED_FEDERATION_CAP` (`aggregate-roots.mjs`): the discovered child projects a sentinel-free parent fans out
/// over, 8 unless `MIXDOG_CODE_GRAPH_FEDERATION_CAP` names a positive integer (`parseInt`: its leading digits), read once.
pub(super) fn federation_cap() -> usize {
    static CAP: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CAP.get_or_init(|| federation_cap_of(std::env::var("MIXDOG_CODE_GRAPH_FEDERATION_CAP").ok().as_deref()))
}
pub(super) fn identity_key(path: &Path) -> Result<String, String> {
    let mut at = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().map_err(|e| format!("code_graph: cannot resolve {}: {e}", path.display()))?.join(path)
    };
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match std::fs::canonicalize(&at) {
            Ok(mut resolved) => {
                resolved.extend(tail.iter().rev());
                return Ok(path_key(&resolved));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => match std::fs::symlink_metadata(&at) {
                // Nothing is there: the name is part of the missing tail.
                Err(absent) if absent.kind() == std::io::ErrorKind::NotFound => {
                    let (Some(parent), Some(name)) = (at.parent(), at.file_name()) else {
                        return Err(format!("code_graph: cannot resolve {}: no existing ancestor", path.display()));
                    };
                    tail.push(name.to_owned());
                    at = parent.to_path_buf();
                }
                Err(other) => return Err(format!("code_graph: cannot resolve {}: {other}", at.display())),
                // Something is there and does not resolve: a dangling link.
                Ok(_) => return Err(format!("code_graph: cannot resolve {}: dangling link", at.display())),
            },
            Err(error) => return Err(format!("code_graph: cannot resolve {}: {error}", at.display())),
        }
    }
}
/// Home and temp: an implicit ancestor walk never crosses them.
fn user_boundaries() -> Vec<String> {
    #[cfg(test)]
    if let Some(boundaries) = LAYOUT.with(|l| l.borrow().as_ref().and_then(|l| l.boundaries.clone())) {
        return boundaries.iter().map(|p| canonical_key(p)).collect();
    }
    [dirs::home_dir(), Some(std::env::temp_dir())].into_iter().flatten().map(|p| canonical_key(&p)).collect()
}
/// Whether an ancestor walk may look at `dir`: always, except outside a test's own tree.
#[cfg(test)]
fn walkable(dir: &Path) -> bool {
    LAYOUT.with(|l| l.borrow().as_ref().is_none_or(|l| dir.starts_with(&l.root)))
}
#[cfg(not(test))]
fn walkable(_dir: &Path) -> bool {
    true
}
/// The directory itself or its nearest ancestor holding a sentinel. `stop_at_user_boundary`
/// marks a guessed root: it yields nothing at home/temp instead of adopting a stray sentinel.
pub(super) fn find_dir_project_root(dir: &Path, stop_at_user_boundary: bool) -> Option<PathBuf> {
    let stops = if stop_at_user_boundary { user_boundaries() } else { Vec::new() };
    let mut current = abs_from(Path::new(""), &dir.to_string_lossy());
    loop {
        if !walkable(&current) {
            return None;
        }
        let parent = current.parent()?.to_path_buf();
        if stops.contains(&canonical_key(&current)) {
            return None;
        }
        if has_sentinel(&current) {
            return Some(current);
        }
        current = parent;
    }
}
fn file_project_root(file: &Path, stop: bool) -> Option<PathBuf> {
    find_dir_project_root(file.parent()?, stop)
}
/// Every anchor exists and resolves to one detectable project: one containing the rest, or the nearest project that
/// encloses them all (packages of one monorepo).
fn aggregate_project_root(args: &Args, base: &Path, stop: bool) -> Option<PathBuf> {
    if args.files.is_empty() || args.files_is_list_string {
        return None;
    }
    let mut roots: Vec<PathBuf> = Vec::new();
    for file in &args.files {
        if is_wildcard(file) {
            return None;
        }
        let abs = abs_from(base, file);
        let root = anchor_project_root(&abs, stop)?;
        if !roots.contains(&root) {
            roots.push(root);
        }
    }
    let enclosing = if roots.len() == 1 {
        roots.pop()
    } else {
        roots.iter().find(|c| roots.iter().all(|r| within(c, r))).cloned().or_else(|| {
            let common = common_ancestor(&roots).filter(|c| !is_filesystem_root(c))?;
            find_dir_project_root(&common, stop)
        })
    }?;
    (!forbidden_root(&enclosing)).then_some(enclosing)
}

/// The Git checkout `path` belongs to: the nearest folder at or above it holding `.git`.
fn nearest_repository(path: &Path) -> Option<&Path> {
    path.ancestors().take_while(|dir| walkable(dir)).find(|dir| dir.join(".git").exists())
}

/// Where a folder lies in a Git checkout.
pub(super) struct Checkout {
    /// The repository's own folder, the same for all its worktrees.
    pub repository: String,
    /// The folder's path in the checkout, empty for its top.
    pub position: String,
}

impl Checkout {
    /// Whether the files of `other` are among those of this folder, in this checkout or another of the repository.
    pub(super) fn holds(&self, other: &Checkout) -> bool {
        self.repository == other.repository
            && (self.position.is_empty() || other.position.strip_prefix(&self.position).is_some_and(|rest| rest.is_empty() || rest.starts_with('/')))
    }
}

/// `folder`'s path in `root` with forward slashes, both resolved; empty when they are the same.
fn position_in(root: &Path, folder: &Path) -> Option<String> {
    let (root, folder) = (std::fs::canonicalize(root).ok()?, std::fs::canonicalize(folder).ok()?);
    Some(folder.strip_prefix(root).ok()?.to_string_lossy().replace('\\', "/"))
}

pub(super) fn checkout_of(folder: &Path) -> Option<Checkout> {
    let top = nearest_repository(folder)?;
    let dot_git = top.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else {
        // A linked worktree's or a submodule's: `.git` names its folder, and that one the folder worktrees share.
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let own = top.join(text.lines().find_map(|line| line.strip_prefix("gitdir:"))?.trim());
        match std::fs::read_to_string(own.join("commondir")) {
            Ok(common) => own.join(common.trim()),
            Err(_) => own,
        }
    };
    Some(Checkout { repository: canonical_key(&git_dir), position: position_in(top, folder)? })
}

/// `folder`'s path in `project`, a root above it, when an index of the project holds the folder's files as one of the folder
/// would: both lie in one checkout, or in none and the project alone is marked as one, and its walk enters the folder. A
/// checkout nested in the project (a submodule, a worktree) is a project of its own: Git's own excludes there are not the
/// project's.
pub(super) fn covered_folder(project: &Path, folder: &Path) -> Option<String> {
    let together = match (nearest_repository(project), nearest_repository(folder)) {
        (Some(ours), Some(theirs)) => canonical_key(ours) == canonical_key(theirs),
        (None, None) => has_sentinel(project) && !has_sentinel(folder),
        _ => false,
    };
    if forbidden_root(project) || !together {
        return None;
    }
    let position = position_in(project, folder).filter(|position| !position.is_empty())?;
    mixdog_graph::walk_enters(project, &project.join(&position)).then_some(position)
}

/// Whether every exact anchor belongs to the same Git checkout, or all to none: the files of separate repositories are
/// never indexed as one tree, whatever folder above them holds them all.
fn one_repository(files: &[String], base: &Path) -> bool {
    let mut repositories = files.iter().filter(|f| !is_wildcard(f)).map(|f| nearest_repository(&abs_from(base, f)).map(path_key));
    let Some(first) = repositories.next() else {
        return true;
    };
    repositories.all(|r| r == first)
}

/// The project an existing anchor belongs to.
fn anchor_project_root(abs: &Path, stop: bool) -> Option<PathBuf> {
    if std::fs::metadata(abs).ok()?.is_dir() { find_dir_project_root(abs, stop) } else { file_project_root(abs, stop) }
}

/// Where each anchor stands, for a refusal: the distinct project roots found, and the anchors with none or no file.
fn anchor_roots_summary(args: &Args, base: &Path, stop: bool) -> String {
    let mut seen: Vec<String> = Vec::new();
    for file in &args.files {
        let abs = abs_from(base, file);
        let entry = if !abs.exists() {
            format!("no file at '{file}'")
        } else {
            match anchor_project_root(&abs, stop) {
                Some(root) => format!("'{}'", root.display()),
                None => format!("no project root above '{file}'"),
            }
        };
        if !seen.contains(&entry) {
            seen.push(entry);
        }
    }
    let more = seen.len().saturating_sub(5);
    seen.truncate(5);
    if more > 0 {
        seen.push(format!("+{more} more"));
    }
    seen.join("; ")
}

/// Aggregate anchors outside any project: the root they share, a bounded sentinel-free tree,
/// or the child project they relocate into — never one tree for the files of separate Git checkouts.
pub(super) fn resolve_aggregate_anchor_root(name: &str, args: &Args, base: &Path, explicit: bool) -> Result<(PathBuf, Args), String> {
    let chosen = aggregate_project_root(args, base, !explicit)
        .or_else(|| bounded_sentinel_free_root(args, base))
        .or_else(|| bounded_exact_file_aggregate_root(args, base, !explicit))
        .map(|root| (root, args.clone()))
        .or_else(|| relocate_under_child_project(args, base))
        .filter(|(_, next)| one_repository(&next.files, base));
    let Some((effective, mut next)) = chosen else {
        let situation = match find_dir_project_root(base, !explicit) {
            Some(project) => format!("the files lie outside the cwd's project '{}'", project.display()),
            None => format!("cwd '{}' is not inside a project", base.display()),
        };
        let candidates: Vec<String> = child_project_roots(base, 5).into_iter().filter(|r| r != base).map(|r| format!("\"{}\"", basename(&r))).collect();
        return Err(format!(
            "{name}: {situation}, and the files share no one project root ({}); pass `cwd` set to the root folder of the repository that holds them, one call per repository.{}",
            anchor_roots_summary(args, base, !explicit),
            if candidates.is_empty() {
                String::new()
            } else {
                format!(" Project roots under this cwd: {} — anchor the call inside one of them.", candidates.join(", "))
            }
        ));
    };
    // Relative anchors keep meaning the caller's cwd after the re-root.
    next.files = next.files.iter().map(|f| abs_from(base, f).to_string_lossy().into_owned()).collect();
    Ok((effective, next))
}
/// One `file` anchor: an error text when it does not exist, else the root it re-homes to. A cwd that may be no root
/// (`forbidden_root`) is none even for a file inside it.
pub(super) fn resolve_file_anchor_root(name: &str, file_arg: &str, base: &Path, explicit: bool) -> Result<FileAnchor, String> {
    let abs = abs_from(base, file_arg);
    if !abs.exists() {
        return Ok(FileAnchor::Error(format!("Error: {name}: file not found: {file_arg}")));
    }
    if explicit || (path_within_root(base, &abs) && !forbidden_root(base)) {
        return Ok(FileAnchor::Root(None));
    }
    let root = if abs.is_dir() {
        find_dir_project_root(&abs, true).or_else(|| (!forbidden_root(&abs) && child_project_roots(&abs, 2).is_empty()).then(|| abs.clone()))
    } else {
        file_project_root(&abs, true).or_else(|| bounded_exact_file_root(&abs))
    };
    match root {
        Some(root) => Ok(FileAnchor::Root(Some(root))),
        None => Err(format!(
            "{name}: no bounded project holds file '{file_arg}' (cwd '{}'; home, temp and drive roots are never indexed whole); pass `cwd` set to the root folder of the repository that holds it.",
            base.display()
        )),
    }
}
/// No anchor and no explicit cwd: the enclosing project root, or the cwd when it is a bounded
/// sentinel-free tree. A filesystem root, home, temp, an unmarked folder above one of them or a parent of several projects is refused.
pub(super) fn resolve_directory_root(name: &str, cwd: &Path) -> Result<PathBuf, String> {
    if let Some(root) = find_dir_project_root(cwd, true) {
        return Ok(root);
    }
    let children = child_project_roots(cwd, 32);
    let boundary_root = find_dir_project_root(cwd, false);
    if !forbidden_root(cwd) && children.len() <= 1 {
        return Ok(cwd.to_path_buf());
    }
    let listed = children.iter().take(5).map(|r| format!("\"{}\"", basename(r))).collect::<Vec<_>>().join(", ");
    Err(format!(
        "{name}: cwd '{}' is not inside a project (no {} at it or any ancestor){}. {}Refusing to index an arbitrary tree. Switch Project with the session tool (set-project), or pass an explicit 'cwd' (repo root) or a 'files' anchor.",
        cwd.display(),
        SENTINELS.join("/"),
        if children.len() > 1 { format!(" and holds {} separate project roots ({listed})", children.len()) } else { String::new() },
        boundary_root.map(|b| format!("The nearest sentinel is at '{}' (home/temp), which is never auto-adopted. ", b.display())).unwrap_or_default()
    ))
}
