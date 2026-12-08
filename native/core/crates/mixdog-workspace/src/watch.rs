//! Watch registry: consumers of one `(path, recursive)` share one OS watch
//! (DS §4.3). Reference-counted; the OS backend is attached by the caller.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// Fixed trailing batching window inside the watcher.
pub const BATCH_WINDOW_MS: u64 = 250;

/// Ignore rule files whose edits can change which paths are visible to non-ignored searches.
const IGNORE_CONTROL_FILES: &[&str] = &[".gitignore", ".ignore", ".rgignore"];

/// Directories unconditionally pruned by non-ignored file search (`walk.rs` `INDEX_PRUNED`).
const SEARCH_PRUNED_DIRS: &[&str] = &[".git", "node_modules"];

type Key = (PathBuf, bool);

#[derive(Default)]
pub struct WatchRegistry {
    counts: HashMap<Key, usize>,
}

/// What the caller must do with the OS watch after a registry change.
#[derive(Debug, PartialEq, Eq)]
pub enum OsWatch {
    Open,
    Keep,
    Close,
}

impl WatchRegistry {
    pub fn add(&mut self, path: &Path, recursive: bool) -> OsWatch {
        let n = self.counts.entry((fold(path), recursive)).or_insert(0);
        *n += 1;
        if *n == 1 { OsWatch::Open } else { OsWatch::Keep }
    }

    pub fn remove(&mut self, path: &Path, recursive: bool) -> OsWatch {
        let key = (fold(path), recursive);
        match self.counts.get_mut(&key) {
            None => OsWatch::Keep,
            Some(n) if *n > 1 => {
                *n -= 1;
                OsWatch::Keep
            }
            Some(_) => {
                self.counts.remove(&key);
                OsWatch::Close
            }
        }
    }

    pub fn open_watches(&self) -> usize {
        self.counts.len()
    }
}

fn fold(path: &Path) -> PathBuf {
    if cfg!(windows) { PathBuf::from(path.to_string_lossy().to_lowercase()) } else { path.to_path_buf() }
}

fn eq_component(name: &OsStr, expected: &str) -> bool {
    if cfg!(windows) { name.to_str().is_some_and(|s| s.eq_ignore_ascii_case(expected)) } else { name == expected }
}

/// Events under `.git/` that may affect repository status, refs (including reftables),
/// index, or ignore rules. Known high-volume internals (`objects/`, `logs/`, `hooks/`,
/// `rr-cache/`, `lfs/`, `fsmonitor--daemon/`, commit-message scratch files, and `*.lock`)
/// are skipped; unknown Git metadata stays observable so new Git storage formats are never lost.
pub fn git_event_delivered(relative_to_git_dir: &Path) -> bool {
    let mut parts = relative_to_git_dir.components();
    let Some(first) = parts.next() else {
        return true;
    };
    let Component::Normal(first_name) = first else {
        return true;
    };
    if eq_component(first_name, "worktrees") {
        let _wt_name = parts.next();
        let rest: PathBuf = parts.collect();
        return git_event_delivered(&rest);
    }
    if eq_component(first_name, "modules") {
        let rest: Vec<_> = parts.collect();
        for i in 1..rest.len() {
            if matches!(rest[i - 1], Component::Normal(n) if eq_component(n, "objects") || eq_component(n, "logs") || eq_component(n, "hooks") || eq_component(n, "lfs"))
            {
                return false;
            }
            if let Component::Normal(n) = rest[i]
                && eq_component(n, "objects")
            {
                return false;
            }
        }
        // Check the deepest git-dir component (last segment after submodule name(s)).
        if rest.len() >= 2 {
            // Walk from each possible submodule root boundary: if any known noise dir/file matches at leaf, filter it.
            let last_is_lock = matches!(rest.last(), Some(Component::Normal(name)) if name.to_str().is_some_and(|s| s.ends_with(".lock") || (cfg!(windows) && s.to_ascii_lowercase().ends_with(".lock"))));
            if last_is_lock {
                return false;
            }
            if matches!(rest.last(), Some(Component::Normal(name)) if is_git_noise_file(name)) {
                return false;
            }
            for i in 1..rest.len() {
                if matches!(rest[i], Component::Normal(n) if is_git_noise_dir(n)) {
                    return false;
                }
            }
        }
        return true;
    }
    if is_git_noise_dir(first_name) {
        return false;
    }
    if eq_component(first_name, "info") {
        return match parts.next() {
            None => true,
            Some(Component::Normal(file)) => eq_component(file, "exclude") && parts.next().is_none(),
            Some(_) => false,
        };
    }
    if let Some(Component::Normal(last)) = relative_to_git_dir.components().next_back()
        && last.to_str().is_some_and(|s| s.ends_with(".lock") || (cfg!(windows) && s.to_ascii_lowercase().ends_with(".lock")))
    {
        return false;
    }
    if parts.next().is_none() && is_git_noise_file(first_name) {
        return false;
    }
    true
}

fn is_git_noise_dir(name: &OsStr) -> bool {
    eq_component(name, "objects")
        || eq_component(name, "logs")
        || eq_component(name, "hooks")
        || eq_component(name, "rr-cache")
        || eq_component(name, "lfs")
        || eq_component(name, "fsmonitor--daemon")
}

fn is_git_noise_file(name: &OsStr) -> bool {
    eq_component(name, "COMMIT_EDITMSG")
        || eq_component(name, "MERGE_MSG")
        || eq_component(name, "SQUASH_MSG")
        || eq_component(name, "TAG_EDITMSG")
        || eq_component(name, "ORIG_HEAD")
        || eq_component(name, "FETCH_HEAD")
        || eq_component(name, "AUTO_MERGE")
}

/// Whether a path inside a git dir names the Git index (`index` or `worktrees/<name>/index`).
pub fn is_git_index_path(relative_to_git_dir: &Path) -> bool {
    let mut parts = relative_to_git_dir.components();
    let Some(Component::Normal(first)) = parts.next() else {
        return false;
    };
    if eq_component(first, "index") {
        return parts.next().is_none();
    }
    if eq_component(first, "worktrees") {
        let _wt_name = parts.next();
        return matches!(parts.next(), Some(Component::Normal(file)) if eq_component(file, "index")) && parts.next().is_none();
    }
    false
}

/// Whether a path inside a git dir can change ignore rules (`info/exclude`).
pub fn is_git_ignore_rule_path(relative_to_git_dir: &Path) -> bool {
    let mut parts = relative_to_git_dir.components();
    matches!(parts.next(), Some(Component::Normal(dir)) if eq_component(dir, "info"))
        && matches!(parts.next(), Some(Component::Normal(file)) if eq_component(file, "exclude"))
        && parts.next().is_none()
}

/// Whether a root-relative path is `.git/info/exclude`.
pub fn is_dot_git_ignore_rule_path(relative: &Path) -> bool {
    let mut parts = relative.components();
    matches!(parts.next(), Some(Component::Normal(dot_git)) if eq_component(dot_git, ".git")) && is_git_ignore_rule_path(&parts.collect::<PathBuf>())
}

/// Whether `path` names an ignore control file (`.gitignore`, `.ignore`, `.rgignore`).
pub fn is_ignore_control_file(path: &Path) -> bool {
    path.file_name().is_some_and(|name| IGNORE_CONTROL_FILES.iter().any(|control| eq_component(name, control)))
}

/// Whether `path` names a `.gitignore` file anywhere in the tree.
pub fn is_gitignore_file(path: &Path) -> bool {
    path.file_name().is_some_and(|name| eq_component(name, ".gitignore"))
}

/// Whether a root-relative path lies inside a directory unconditionally pruned by non-ignored
/// file search (`.git`, `node_modules`). Ignore control files are checked separately.
pub fn is_search_pruned_path(relative: &Path) -> bool {
    relative.components().any(|component| match component {
        Component::Normal(name) => SEARCH_PRUNED_DIRS.iter().any(|dir| eq_component(name, dir)),
        _ => false,
    })
}

/// Cached per-root `ignore::gitignore::Gitignore` matcher built from the root's real ignore files.
/// Tracks whether non-ignored ancestor directories contain nested `.gitignore` files so nested
/// negation rules (e.g. `sub/.gitignore` containing `!keep.log`) are never masked by root rules.
pub struct RootIgnoreMatcher {
    root: PathBuf,
    matcher: ignore::gitignore::Gitignore,
    nested_gitignore: Mutex<HashMap<PathBuf, bool>>,
}

impl RootIgnoreMatcher {
    /// Build a matcher for non-ignored search coverage under `root`.
    /// Loads only `<root>/.gitignore`, matching the non-ignored index walker (`walk.rs`/`glob.rs`).
    pub fn for_search(root: &Path, _git_dirs: &[PathBuf]) -> Self {
        let mut builder = ignore::gitignore::GitignoreBuilder::new(root);
        let _ = builder.case_insensitive(cfg!(windows));
        let _ = builder.add(root.join(".gitignore"));
        let matcher = builder.build().unwrap_or_else(|_| ignore::gitignore::Gitignore::empty());
        Self { root: root.to_path_buf(), matcher, nested_gitignore: Mutex::new(HashMap::new()) }
    }

    /// Build a matcher for `git status` watch filtering under `root`.
    /// Loads `<common_dir>/info/exclude`, `<root>/.git/info/exclude`, and `<root>/.gitignore`.
    pub fn for_git(root: &Path, common_dir: Option<&Path>) -> Self {
        let mut builder = ignore::gitignore::GitignoreBuilder::new(root);
        let _ = builder.case_insensitive(cfg!(windows));
        let mut seen_excludes = Vec::new();
        if let Some(dir) = common_dir {
            let exclude = dir.join("info").join("exclude");
            let _ = builder.add(&exclude);
            seen_excludes.push(exclude);
        }
        let default_exclude = root.join(".git").join("info").join("exclude");
        if !seen_excludes.contains(&default_exclude) {
            let _ = builder.add(&default_exclude);
        }
        let _ = builder.add(root.join(".gitignore"));
        let matcher = builder.build().unwrap_or_else(|_| ignore::gitignore::Gitignore::empty());
        Self { root: root.to_path_buf(), matcher, nested_gitignore: Mutex::new(HashMap::new()) }
    }

    fn dir_may_have_nested_gitignore(&self, rel_dir: &Path) -> bool {
        let mut cache = self.nested_gitignore.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(&cached) = cache.get(rel_dir) {
            return cached;
        }
        let has_nested = match mixdog_fsio::metadata(&mixdog_fsio::Unlaned, &self.root.join(rel_dir).join(".gitignore")) {
            Ok(_) => true,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => false,
            Err(_) => true,
        };
        if cache.len() < 4096 {
            cache.insert(rel_dir.to_path_buf(), has_nested);
        }
        has_nested
    }

    /// Evaluates root ignore rules while consulting non-ignored ancestor directories for nested
    /// `.gitignore` files. Once an ancestor directory itself is ignored by root rules (with no
    /// nested `.gitignore` above it), Git and the index walker prune that entire subtree, so
    /// files inside it (e.g. `target/...`) are immediately confirmed ignored without probing inside.
    /// If any non-ignored ancestor contains a nested `.gitignore`, exclusion is uncertain and we
    /// return `false` so callers never suppress a path un-ignored by a nested rule.
    fn is_ignored_conservatively(&self, relative: &Path, is_dir: bool) -> bool {
        let mut prefix = PathBuf::new();
        let mut components = relative.components().peekable();
        while let Some(component) = components.next() {
            let is_last = components.peek().is_none();
            prefix.push(component.as_os_str());
            if is_last {
                return self.matcher.matched(&prefix, is_dir).is_ignore();
            }
            if self.matcher.matched(&prefix, true).is_ignore() {
                return true;
            }
            if self.dir_may_have_nested_gitignore(&prefix) {
                return false;
            }
        }
        false
    }

    /// Whether `relative` (relative to the matcher's root) is ignored by the root's ignore rules
    /// and cannot be un-ignored by any nested `.gitignore` in a non-ignored ancestor directory.
    /// Ignore control files anywhere in the tree are never treated as ignored.
    pub fn is_ignored(&self, relative: &Path, is_dir: bool) -> bool {
        if relative.as_os_str().is_empty() || relative.has_root() {
            return false;
        }
        if is_ignore_control_file(relative) || is_dot_git_ignore_rule_path(relative) {
            return false;
        }
        self.is_ignored_conservatively(relative, is_dir)
    }

    /// Whether `relative` should be filtered out for non-ignored search coverage:
    /// never filters ignore control files (including `.git/info/exclude`), always prunes
    /// `.git` and `node_modules`, and otherwise checks the root's real ignore rules conservatively
    /// against nested `.gitignore` files.
    pub fn is_search_noise(&self, relative: &Path) -> bool {
        if relative.as_os_str().is_empty() || relative.has_root() {
            return false;
        }
        if is_ignore_control_file(relative) || is_dot_git_ignore_rule_path(relative) {
            return false;
        }
        if is_search_pruned_path(relative) {
            return true;
        }
        self.is_ignored_conservatively(relative, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_consumers_share_one_os_watch() {
        let mut r = WatchRegistry::default();
        assert_eq!(r.add(Path::new("/p"), true), OsWatch::Open);
        assert_eq!(r.add(Path::new("/p"), true), OsWatch::Keep);
        assert_eq!(r.add(Path::new("/p"), false), OsWatch::Open);
        assert_eq!(r.remove(Path::new("/p"), true), OsWatch::Keep);
        assert_eq!(r.remove(Path::new("/p"), true), OsWatch::Close);
        assert_eq!(r.open_watches(), 1);
    }

    #[test]
    fn objects_skipped() {
        assert!(!git_event_delivered(Path::new("objects/ab/cd")));
        assert!(!git_event_delivered(Path::new("logs/HEAD")));
        assert!(!git_event_delivered(Path::new("logs/refs/heads/main")));
        assert!(!git_event_delivered(Path::new("COMMIT_EDITMSG")));
        assert!(!git_event_delivered(Path::new("index.lock")));
        assert!(git_event_delivered(Path::new("HEAD")));
        assert!(git_event_delivered(Path::new("index")));
        assert!(git_event_delivered(Path::new("refs/heads/x")));
        assert!(git_event_delivered(Path::new("packed-refs")));
        assert!(git_event_delivered(Path::new("info/exclude")));
        assert!(git_event_delivered(Path::new("MERGE_HEAD")));
        assert!(git_event_delivered(Path::new("REBASE_HEAD")));
        assert!(git_event_delivered(Path::new("CHERRY_PICK_HEAD")));
        assert!(git_event_delivered(Path::new("REVERT_HEAD")));
        assert!(git_event_delivered(Path::new("modules/sub/HEAD")));
        assert!(git_event_delivered(Path::new("modules/packages/foo/refs/heads/main")));
        assert!(git_event_delivered(Path::new("modules/sub/index")));
        assert!(git_event_delivered(Path::new("reftable/tables.list")));
        assert!(git_event_delivered(Path::new("reftable/0x000000000001-0x000000000002-deadbeef.ref")));
        assert!(!git_event_delivered(Path::new("modules/sub/objects/ab/cd")));
        assert!(!git_event_delivered(Path::new("modules/sub/logs/HEAD")));
        assert!(!git_event_delivered(Path::new("modules/sub/COMMIT_EDITMSG")));
        assert!(is_git_index_path(Path::new("index")));
        assert!(is_git_index_path(Path::new("worktrees/feat/index")));
        assert!(!is_git_index_path(Path::new("HEAD")));
    }

    #[test]
    fn root_ignore_matcher_uses_gitignore_rules_without_dropping_trackable_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join(".git/info")).unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();
        std::fs::write(root.join(".gitignore"), "target/\napps/desktop/dist/\n*.log\n").unwrap();
        std::fs::write(root.join("sub/.gitignore"), "!keep.log\n").unwrap();
        std::fs::write(root.join(".git/info/exclude"), "local-scratch/\n").unwrap();
        std::fs::write(root.join(".ignore"), "search-only-ignored/\n").unwrap();

        let search = RootIgnoreMatcher::for_search(root, &[root.join(".git")]);
        let git = RootIgnoreMatcher::for_git(root, Some(&root.join(".git")));

        // Nested `.gitignore` in a non-ignored ancestor keeps paths observable so `!keep.log` is never masked.
        assert!(!search.is_search_noise(Path::new("sub/keep.log")));
        assert!(!git.is_ignored(Path::new("sub/keep.log"), false));
        // Root-level `*.log` with no nested `.gitignore` is still ignored.
        assert!(search.is_search_noise(Path::new("app.log")));
        assert!(git.is_ignored(Path::new("app.log"), false));

        // Trackable directories not listed in `.gitignore` are never dropped.
        assert!(!search.is_search_noise(Path::new("build/installer.nsh")));
        assert!(!search.is_search_noise(Path::new("apps/desktop/build/installer.nsh")));
        assert!(!git.is_ignored(Path::new("build/installer.nsh"), false));
        assert!(!git.is_ignored(Path::new("apps/desktop/build/installer.nsh"), false));

        // Project-ignored directories match via Gitignore::matched_path_or_any_parents.
        assert!(search.is_search_noise(Path::new("target/debug/foo.o")));
        assert!(git.is_ignored(Path::new("target/debug/foo.o"), false));
        assert!(search.is_search_noise(Path::new("apps/desktop/dist/main.js")));
        assert!(git.is_ignored(Path::new("apps/desktop/dist/main.js"), false));

        // `.git/info/exclude` applies to git only; search walker reads `.gitignore` only.
        assert!(!search.is_search_noise(Path::new("local-scratch/temp.bin")));
        assert!(git.is_ignored(Path::new("local-scratch/temp.bin"), false));

        // `.ignore` is not applied by either the search index walker or git.
        assert!(!search.is_search_noise(Path::new("search-only-ignored/a.txt")));
        assert!(!git.is_ignored(Path::new("search-only-ignored/a.txt"), false));

        // `node_modules` and `.git` internals are always pruned for non-ignored search.
        assert!(search.is_search_noise(Path::new("node_modules/pkg/index.js")));
        assert!(search.is_search_noise(Path::new(".git/objects/ab/cd")));

        // Ignore control files anywhere in the tree are never filtered out.
        for control in [
            Path::new(".gitignore"),
            Path::new("build/.gitignore"),
            Path::new("target/.gitignore"),
            Path::new("sub/.ignore"),
            Path::new(".rgignore"),
            Path::new(".git/info/exclude"),
        ] {
            assert!(!search.is_search_noise(control), "search must never filter {}", control.display());
            assert!(!git.is_ignored(control, false), "git must never filter {}", control.display());
        }

        assert!(is_ignore_control_file(Path::new(".gitignore")));
        assert!(is_ignore_control_file(Path::new("build/.gitignore")));
        assert!(is_ignore_control_file(Path::new("sub/.ignore")));
        assert!(is_ignore_control_file(Path::new(".rgignore")));
        assert!(!is_ignore_control_file(Path::new("src/main.rs")));

        assert!(is_gitignore_file(Path::new(".gitignore")));
        assert!(is_gitignore_file(Path::new("build/.gitignore")));
        assert!(!is_gitignore_file(Path::new(".ignore")));

        assert!(is_git_ignore_rule_path(Path::new("info/exclude")));
        assert!(!is_git_ignore_rule_path(Path::new("objects/ab/cd")));
        assert!(!is_git_ignore_rule_path(Path::new("HEAD")));
    }
}
