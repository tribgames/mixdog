//! "Commit the selected files", assembled in a scratch index instead of the user's: the commit is built from HEAD plus the
//! work-tree content of the selected paths in a throwaway index file outside the repository (`GIT_INDEX_FILE`), and the only write
//! to the user's index happens after the commit object exists and the branch has moved, by git itself (`reset`, under git's own
//! `index.lock`). Everything before `update-ref HEAD <new> <old>` (compare-and-swap) touches only the scratch index and the object
//! database, so an interrupted run leaves the index, HEAD and every ref as they were.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use sha2::Digest;
use sha2::Sha256;

use crate::engine::COMMIT_SCRATCH_PREFIX;
use crate::engine::Repo;
use crate::error::ScmFailure;
use crate::git::RunOptions;
use crate::git::nul_records;
use crate::inspect::status::GitFileEntry;
use crate::repo::on_lane;

/// The hooks git runs for `commit -m`, in git's own order.
const COMMIT_HOOKS: [&str; 4] = ["pre-commit", "prepare-commit-msg", "commit-msg", "post-commit"];
const CLEANUP_MODES: [&str; 5] = ["strip", "whitespace", "verbatim", "scissors", "default"];

fn literal(path: &str) -> String {
    format!(":(literal){path}")
}

fn comparable(path: &str) -> Cow<'_, str> {
    let already_normal =
        if cfg!(windows) { path.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase() && b != b'\\') } else { !path.as_bytes().contains(&b'\\') };
    if already_normal {
        return Cow::Borrowed(path);
    }
    let normalized = path.replace('\\', "/");
    if cfg!(windows) { Cow::Owned(normalized.to_lowercase()) } else { Cow::Owned(normalized) }
}

fn assert_commit_path(path: &str) -> Result<(), ScmFailure> {
    // Argument-injection guard on the caller's exact bytes: a pathspec may never read as an
    // option, an absolute or drive path, a traversal, or a NUL-spliced value.
    let drive = path.len() >= 3 && path.as_bytes()[0].is_ascii_alphabetic() && path.as_bytes()[1] == b':' && matches!(path.as_bytes()[2], b'/' | b'\\');
    if path.starts_with('-')
        || path.contains('\0')
        || path.starts_with(['/', '\\'])
        || Path::new(path).is_absolute()
        || drive
        || path.split(['/', '\\']).any(|part| part == "..")
    {
        return Err(ScmFailure::invalid("paths", format!("a repository-relative path, not {path}")));
    }
    Ok(())
}

fn within_selection(prefixes: &[String], path: &str) -> bool {
    let value = comparable(path);
    let value: &str = &value;
    prefixes.iter().any(|prefix| value == prefix || value.strip_prefix(prefix.as_str()).is_some_and(|rest| rest.starts_with('/')))
}

fn outside(prefixes: &[String], paths: impl IntoIterator<Item = String>) -> Vec<String> {
    paths.into_iter().filter(|path| !within_selection(prefixes, path)).collect()
}

struct PathSet {
    exact: HashSet<String>,
    ancestors: HashSet<String>,
}

impl PathSet {
    fn from_paths(paths: &[String]) -> Self {
        let mut exact = HashSet::with_capacity(paths.len());
        let mut ancestors = HashSet::new();
        for path in paths {
            let norm = comparable(path);
            for (slash, _) in norm.match_indices('/') {
                let prefix = &norm[..slash];
                if !ancestors.contains(prefix) {
                    ancestors.insert(prefix.to_owned());
                }
            }
            exact.insert(norm.into_owned());
        }
        Self { exact, ancestors }
    }

    fn collides_normalized(&self, norm: &str) -> bool {
        self.ancestors.contains(norm) || norm.match_indices('/').any(|(slash, _)| self.exact.contains(&norm[..slash]))
    }

    fn colliding_members<'a>(&'a self, index: &HashMap<String, String>) -> (HashSet<&'a str>, HashSet<&'a str>) {
        let mut exact_hits = HashSet::new();
        let mut ancestor_hits = HashSet::new();
        if self.exact.is_empty() {
            return (exact_hits, ancestor_hits);
        }
        for other in index.keys() {
            let norm = comparable(other);
            let norm: &str = &norm;
            if self.exact.contains(norm) {
                continue;
            }
            if let Some(prefix) = self.ancestors.get(norm) {
                ancestor_hits.insert(prefix.as_str());
            }
            for (slash, _) in norm.match_indices('/') {
                if let Some(hit) = self.exact.get(&norm[..slash]) {
                    exact_hits.insert(hit.as_str());
                }
            }
        }
        (exact_hits, ancestor_hits)
    }
}

fn colliding_staged_paths(specs: &[String], changed: &[String], index: &HashMap<String, String>) -> Vec<String> {
    if changed.is_empty() || index.is_empty() {
        return Vec::new();
    }
    let selected: HashSet<String> = specs.iter().map(|spec| comparable(spec).into_owned()).collect();
    let committed = PathSet::from_paths(changed);
    let mut collisions: Vec<String> = index
        .keys()
        .filter(|path| {
            let norm = comparable(path);
            let norm: &str = &norm;
            !selected.contains(norm) && committed.collides_normalized(norm)
        })
        .cloned()
        .collect();
    collisions.sort();
    collisions
}

fn partition_refreshable_paths<'a>(
    changed: &'a [String],
    changed_norm: &[Cow<'_, str>],
    committed: &PathSet,
    built_from: &HashMap<String, String>,
    current: &HashMap<String, String>,
) -> (Vec<&'a String>, Vec<&'a String>) {
    let (exact_hits, ancestor_hits) = committed.colliding_members(current);
    let mut moved = Vec::new();
    let mut refreshable = Vec::new();
    for (path, norm) in changed.iter().zip(changed_norm) {
        let norm: &str = norm;
        let entry_changed = current.get(path).map(String::as_str).unwrap_or("") != built_from.get(path).map(String::as_str).unwrap_or("");
        let collided = !entry_changed
            && (exact_hits.contains(norm) || (!ancestor_hits.is_empty() && norm.match_indices('/').any(|(slash, _)| ancestor_hits.contains(&norm[..slash]))));
        if entry_changed || collided {
            moved.push(path);
        } else {
            refreshable.push(path);
        }
    }
    (moved, refreshable)
}

fn parse_commit_object(raw: &str) -> (Vec<String>, Vec<(String, String)>, String) {
    let normalized = raw.replace("\r\n", "\n");
    let (header, message) = normalized.split_once("\n\n").unwrap_or((normalized.as_str(), ""));
    let mut parents = Vec::new();
    let mut author_env = Vec::new();
    for line in header.lines() {
        if line.starts_with(' ') {
            continue;
        }
        if let Some(parent) = line.strip_prefix("parent ") {
            let oid = parent.trim();
            if !oid.is_empty() {
                parents.push(oid.to_owned());
            }
        } else if let Some(rest) = line.strip_prefix("author ")
            && let Some(gt) = rest.rfind('>')
            && let Some(lt) = rest[..gt].rfind('<')
        {
            let name = rest[..lt].strip_suffix(' ').unwrap_or(&rest[..lt]);
            let email = &rest[lt + 1..gt];
            let date = rest[gt + 1..].trim();
            if !name.is_empty() {
                author_env.push(("GIT_AUTHOR_NAME".to_owned(), name.to_owned()));
            }
            if !email.is_empty() {
                author_env.push(("GIT_AUTHOR_EMAIL".to_owned(), email.to_owned()));
            }
            if !date.is_empty() {
                author_env.push(("GIT_AUTHOR_DATE".to_owned(), date.to_owned()));
            }
        }
    }
    let existing_message = message.trim_end_matches('\n').to_owned();
    (parents, author_env, existing_message)
}

fn listed(paths: &[String]) -> String {
    paths.iter().take(10).cloned().collect::<Vec<_>>().join(", ")
}

/// The scratch directory, removed when the transaction ends however it ends.
struct Scratch(PathBuf);

impl Scratch {
    /// `mkdtemp(<root>/mixdog-commit-<pid>-XXXXXX)`: named for its owner from the moment it
    /// exists, so a later commit's sweep can tell when the owner is gone.
    fn create(root: &Path) -> Result<Self, ScmFailure> {
        const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
        static NEXT: AtomicU64 = AtomicU64::new(0);
        loop {
            let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
            let mut hash = Sha256::new();
            hash.update(nanos.to_le_bytes());
            hash.update(NEXT.fetch_add(1, Ordering::Relaxed).to_le_bytes());
            let suffix: String = hash.finalize().iter().take(6).map(|byte| char::from(ALPHABET[usize::from(*byte) % ALPHABET.len()])).collect();
            let path = root.join(format!("{COMMIT_SCRATCH_PREFIX}{}-{suffix}", std::process::id()));
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Self(path)),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn not_in_repository(paths: &[String]) -> ScmFailure {
    ScmFailure::refused("PATH_UNKNOWN", format!("Not in this repository: {}. Refresh Source Control and try again.", listed(paths)))
}

/// git's own rule for "there is a hook here": the file must be executable, not merely present.
/// Windows has no executable bit, so there presence is the whole test.
fn executable_hook(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_is_a_prefix_match_on_path_components() {
        let prefixes = vec![comparable("src/a").into_owned()];
        assert!(within_selection(&prefixes, "src/a"));
        assert!(within_selection(&prefixes, "src/a/b.txt"));
        assert!(!within_selection(&prefixes, "src/ab.txt"));
    }

    #[test]
    fn collision_checks_detect_ancestor_and_descendant_conflicts_across_index_entries() {
        let index: HashMap<String, String> = [
            ("notes/draft", "100644 aaa 0"),
            ("notes/nested/file", "100644 bbb 0"),
            ("notes2", "100644 ccc 0"),
            ("dir", "100644 ddd 0"),
            ("dir/keep", "100644 eee 0"),
            ("other/file", "100644 fff 0"),
            ("selected/child", "100644 111 0"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let specs = vec!["notes".to_owned(), "dir/sub/new".to_owned(), "selected/child".to_owned()];
        let changed = vec!["notes".to_owned(), "dir/sub/new".to_owned(), "selected".to_owned()];
        assert_eq!(colliding_staged_paths(&specs, &changed, &index), vec!["dir", "notes/draft", "notes/nested/file"]);

        let built_from: HashMap<String, String> = [("notes", "100644 aaa 0"), ("clean.txt", "100644 bbb 0"), ("edited.txt", "100644 ccc 0")]
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v.to_owned()))
            .collect();
        let current: HashMap<String, String> = [
            ("notes", "100644 aaa 0"),
            ("notes/draft", "100644 ddd 0"),
            ("notes2", "100644 111 0"),
            ("dir", "100644 eee 0"),
            ("clean.txt", "100644 bbb 0"),
            ("edited.txt", "100644 fff 0"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect();
        let refresh_changed = vec!["notes".to_owned(), "dir/sub/new".to_owned(), "clean.txt".to_owned(), "edited.txt".to_owned()];
        let committed = PathSet::from_paths(&refresh_changed);
        let changed_norm: Vec<Cow<'_, str>> = refresh_changed.iter().map(|path| comparable(path)).collect();
        let (moved, refreshable) = partition_refreshable_paths(&refresh_changed, &changed_norm, &committed, &built_from, &current);
        assert_eq!(moved, vec![&refresh_changed[0], &refresh_changed[1], &refresh_changed[3]]);
        assert_eq!(refreshable, vec![&refresh_changed[2]]);
    }

    #[test]
    fn option_like_and_traversing_paths_are_refused() {
        for bad in ["-x", "../x", "a/../b", "/abs", "C:\\x", "a\0b"] {
            assert!(assert_commit_path(bad).is_err(), "{bad}");
        }
        assert!(assert_commit_path("src/ok.rs").is_ok());
    }

    /// `mkdtemp(<root>/mixdog-commit-<pid>-XXXXXX)`: the owner's pid, then six alphanumerics;
    /// two scratch directories never share a name, and one is removed when its transaction ends.
    #[test]
    fn a_scratch_directory_is_named_for_its_owner_and_removed_with_it() {
        let root = tempfile::tempdir().unwrap();
        let (first, second) = (Scratch::create(root.path()).unwrap(), Scratch::create(root.path()).unwrap());
        assert_ne!(first.0, second.0);
        let name = first.0.file_name().unwrap().to_str().unwrap().to_owned();
        let suffix = name.strip_prefix(&format!("mixdog-commit-{}-", std::process::id())).expect("owner pid in the name");
        assert!(suffix.len() == 6 && suffix.chars().all(|c| c.is_ascii_alphanumeric()), "{name}");
        assert!(first.0.is_dir());
        let path = first.0.clone();
        drop(first);
        assert!(!path.exists());
    }
}

/// Windows spells a canonical path with a verbatim prefix; Node's realpath answers the plain spelling git also uses (a drive path,
/// or `\\server\share` for `\\?\UNC\server\share`): the one normalization of git_launch.
fn plain_path(path: PathBuf) -> PathBuf {
    match path.to_str().and_then(|text| text.strip_prefix(r"\\?\")).and_then(crate::git_launch::normalize_verbatim) {
        Some(plain) => PathBuf::from(plain),
        None => path,
    }
}

/// Test-only stand-in for Node's `commitRefreshProbe.betweenReadAndReplace`: the refresh stops here, lock held, until released.
#[cfg(test)]
pub(crate) mod commit_gate {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex};
    use tokio::sync::Notify;

    type Gate = (Arc<Notify>, Arc<Notify>);
    static GATES: Mutex<Option<HashMap<PathBuf, Gate>>> = Mutex::new(None);

    /// Arms the gate of one repository's git directory: `(reached, release)`.
    pub(crate) fn arm(git_dir: &Path) -> Gate {
        let gate: Gate = (Arc::new(Notify::new()), Arc::new(Notify::new()));
        GATES.lock().unwrap().get_or_insert_with(HashMap::new).insert(git_dir.to_path_buf(), gate.clone());
        gate
    }

    pub(super) async fn between_read_and_replace(git_dir: &Path) {
        let gate = GATES.lock().unwrap().as_mut().and_then(|gates| gates.remove(git_dir));
        if let Some((reached, release)) = gate {
            reached.notify_one();
            release.notified().await;
        }
    }
}

#[cfg(test)]
mod plain_path_tests {
    use super::plain_path;
    use std::path::PathBuf;

    /// libuv's realpath words `\\?\UNC\server\share\r` as `\\server\share\r` and `\\?\C:\r` as `C:\r`; anything else stays.
    #[test]
    fn a_verbatim_path_is_spelled_as_libuv_spells_it() {
        assert_eq!(plain_path(PathBuf::from(r"\\?\UNC\server\share\repo")), PathBuf::from(r"\\server\share\repo"));
        assert_eq!(plain_path(PathBuf::from(r"\\?\C:\repo")), PathBuf::from(r"C:\repo"));
        assert_eq!(plain_path(PathBuf::from(r"\\?\Volume{1}\repo")), PathBuf::from(r"\\?\Volume{1}\repo"));
    }
}

impl Repo {
    /// Every entry of the user's index: path → "<mode> <object> <stage>".
    async fn index_snapshot(&self) -> Result<HashMap<String, String>, ScmFailure> {
        let raw = self.run(&["ls-files", "--stage", "-z"]).await?;
        Ok(nul_records(&raw)
            .filter_map(|record| {
                let tab = record.find('\t')?;
                Some((record[tab + 1..].to_owned(), record[..tab].to_owned()))
            })
            .collect())
    }

    async fn in_index(&self, path: &str) -> Result<bool, ScmFailure> {
        let spec = literal(path);
        self.succeeds(&["ls-files", "--error-unmatch", "--", &spec]).await
    }

    async fn in_head(&self, path: &str) -> Result<bool, ScmFailure> {
        let spec = literal(path);
        let output = self.scm.git.outcome(&self.cancel, self.root()?, &["ls-tree", "-r", "--name-only", "HEAD", "--", &spec], &RunOptions::default()).await?;
        Ok(output.success() && !output.stdout_text().trim().is_empty())
    }

    /// `existsInsideWorktree`: asks git for the work-tree root each time (git-commit-transaction.ts), and answers whether `path`
    /// lies under it and exists. A git that cannot name a root is "not inside".
    async fn inside_worktree(&self, path: &str) -> Result<bool, ScmFailure> {
        let root = match self.scm.git.run(&self.cancel, &self.cwd, &["rev-parse", "--show-toplevel"]).await {
            Ok(text) => text.trim().to_owned(),
            Err(ScmFailure::Cancelled) => return Err(ScmFailure::Cancelled),
            Err(_) => String::new(),
        };
        if root.is_empty() {
            return Ok(false);
        }
        let absolute: std::path::PathBuf = self.cwd.join(path).components().collect();
        let comparable_text = |text: &str| {
            let normalized = text.replace('\\', "/");
            if cfg!(windows) { normalized.to_lowercase() } else { normalized }
        };
        let prefix = format!("{}/", comparable_text(&root).trim_end_matches('/'));
        if !comparable_text(&absolute.to_string_lossy()).starts_with(&prefix) {
            return Ok(false);
        }
        Ok(absolute.exists())
    }

    /// Commits `paths` with `message`; the result is git's one-line summary.
    pub async fn commit_paths(&self, message: &str, paths: &[String]) -> Result<String, ScmFailure> {
        if message.trim().is_empty() {
            return Err(ScmFailure::invalid("message", "a commit message"));
        }
        let requested: Vec<&String> = paths.iter().filter(|path| !path.is_empty()).collect();
        if requested.is_empty() {
            return Err(ScmFailure::invalid("paths", "at least one file to commit"));
        }
        for path in &requested {
            assert_commit_path(path)?;
        }
        self.at_real_cwd().await?.commit_paths_at(message, paths).await
    }

    /// Amends HEAD with the work-tree content of `paths` (assembled in the scratch index so checked-but-unstaged edits go in
    /// and staged-but-unchecked content stays out) and optional `message` (empty reuses HEAD's message).
    pub async fn amend_paths(&self, message: &str, paths: &[String], expected_head: Option<&str>) -> Result<String, ScmFailure> {
        let requested: Vec<&String> = paths.iter().filter(|path| !path.is_empty()).collect();
        for path in &requested {
            assert_commit_path(path)?;
        }
        self.at_real_cwd().await?.amend_paths_at(message, paths, expected_head).await
    }

    /// This repository at its real cwd: git reports the worktree by its real path, so the selection is resolved from the real
    /// cwd too (`realpath(resolve(cwd))`, git-commit-transaction.ts:1288); a spelling the OS resolves differently would place
    /// every selected file outside the repository. An unresolvable cwd stays as given, as Node's `.catch`.
    async fn at_real_cwd(&self) -> Result<Repo, ScmFailure> {
        let place = self.cwd.clone();
        let real = on_lane(self.scm.lane, &self.cancel, move || std::fs::canonicalize(&place).ok().map(plain_path)).await?;
        Ok(Repo { cwd: real.unwrap_or_else(|| self.cwd.clone()), ..self.clone() })
    }

    async fn ensure_repository_identity(&self) -> Result<(), ScmFailure> {
        // repositoryIdentity: the repository is asked who it is before anything else is read.
        let identity = self.scm.git.outcome(&self.cancel, &self.cwd, &["rev-parse", "--absolute-git-dir", "--show-toplevel"], &RunOptions::default()).await;
        let named = identity.as_ref().is_ok_and(|out| {
            let text = out.stdout_text();
            let mut lines = text.lines().map(str::trim);
            out.success() && lines.next().is_some_and(|line| !line.is_empty()) && lines.next().is_some_and(|line| !line.is_empty())
        });
        if !named {
            return Err(ScmFailure::git("This folder is not a Git repository."));
        }
        Ok(())
    }

    async fn resolve_addable(&self, requested: &[&String]) -> Result<(Vec<String>, Vec<String>), ScmFailure> {
        let specs = self.resolve_selection(requested).await?;
        let mut addable = Vec::new();
        for spec in &specs {
            if self.inside_worktree(spec).await? || self.in_head(spec).await? {
                addable.push(spec.clone());
            } else if !self.in_index(spec).await? {
                return Err(not_in_repository(std::slice::from_ref(spec)));
            }
        }
        Ok((specs, addable))
    }

    async fn commit_paths_at(&self, message: &str, paths: &[String]) -> Result<String, ScmFailure> {
        let requested: Vec<&String> = paths.iter().filter(|path| !path.is_empty()).collect();
        self.ensure_repository_identity().await?;
        let _scope = self.write_scope().await?;
        let (specs, addable) = self.resolve_addable(&requested).await?;
        self.write_through_scratch_index(message, &specs, &addable, false, None).await
    }

    async fn amend_paths_at(&self, message: &str, paths: &[String], expected_head: Option<&str>) -> Result<String, ScmFailure> {
        let requested: Vec<&String> = paths.iter().filter(|path| !path.is_empty()).collect();
        self.ensure_repository_identity().await?;
        let _scope = self.write_scope().await?;
        let (specs, addable) = if requested.is_empty() {
            if let Some(op) = self.operation() {
                return Err(ScmFailure::refused(
                    "OPERATION_IN_PROGRESS",
                    format!("A {} is in progress. Continue or abort it before committing files.", crate::repo::operation_verb(op)),
                ));
            }
            let conflicted = self.conflicted_paths().await;
            if !conflicted.is_empty() {
                return Err(ScmFailure::refused("PATH_CONFLICTED", format!("Resolve the conflict in {} before committing it.", listed(&conflicted))));
            }
            (Vec::new(), Vec::new())
        } else {
            self.resolve_addable(&requested).await?
        };
        self.write_through_scratch_index(message, &specs, &addable, true, expected_head).await
    }

    /// Lines the caller's input up against the repository's own path list instead of
    /// rewriting the string, and refuses what matches nothing or more than one entry.
    async fn resolve_selection(&self, requested: &[&String]) -> Result<Vec<String>, ScmFailure> {
        self.touched();
        let status = crate::inspect::status::node_status(&self.scm.git, self.scm.lane, &self.cancel, &self.cwd, false, false).await?;
        if !status.repository {
            return Err(ScmFailure::git("This folder is not a Git repository."));
        }
        let mut entries: HashMap<&str, &GitFileEntry> = HashMap::new();
        for file in &status.files {
            entries.insert(&file.path, file);
            if let Some(old) = &file.old_path {
                entries.insert(old, file);
            }
        }
        let mut candidates: Option<Vec<String>> = None;
        let mut selected: Vec<(String, Option<&GitFileEntry>)> = Vec::new();
        let (mut unknown, mut ambiguous) = (Vec::new(), Vec::new());
        for raw in requested {
            let mut matched = String::new();
            if entries.contains_key(raw.as_str()) || self.in_index(raw).await? {
                matched = (*raw).clone();
            }
            if matched.is_empty() {
                if candidates.is_none() {
                    let mut all = self.ls_files(&[]).await?;
                    all.extend(entries.keys().map(|key| (*key).to_owned()));
                    candidates = Some(all);
                }
                let wanted = comparable(raw);
                let found: HashSet<&String> = candidates.as_ref().into_iter().flatten().filter(|candidate| comparable(candidate) == wanted).collect();
                match found.len() {
                    0 => {}
                    1 => matched = found.into_iter().next().cloned().unwrap_or_default(),
                    _ => {
                        ambiguous.push((*raw).clone());
                        continue;
                    }
                }
            }
            if matched.is_empty() && self.inside_worktree(raw).await? {
                matched = (*raw).clone();
            }
            if matched.is_empty() {
                unknown.push((*raw).clone());
                continue;
            }
            let entry = entries.get(matched.as_str()).copied();
            selected.push((matched, entry));
        }
        refuse_selection(&unknown, &ambiguous, &selected, &status.operation)?;
        Ok(selection_specs(selected))
    }

    async fn hook(&self, index_file: &Path, enabled: bool, name: &str, args: &[&str], advisory: bool) -> Result<(), ScmFailure> {
        if !enabled {
            return Ok(());
        }
        let mut argv = vec!["hook", "run", "--ignore-missing", name];
        if !args.is_empty() {
            argv.push("--");
            argv.extend(args);
        }
        let options = RunOptions { index_file: Some(index_file.to_path_buf()), protect_hook: true, ..RunOptions::default() };
        match self.scm.git.text(&self.cancel, self.root()?, &argv, &options).await {
            Ok(_) => Ok(()),
            // git ignores post-commit's exit status; every other hook is a veto.
            Err(_) if advisory => Ok(()),
            Err(ScmFailure::Command { text, .. }) => Err(ScmFailure::refused(
                "HOOK_REFUSED",
                if text.is_empty() { format!("The {name} hook refused this commit.") } else { format!("The {name} hook refused this commit:\n{text}") },
            )),
            Err(other) => Err(other),
        }
    }

    /// `hookRunnerAvailable`: whether this git has `git hook run`, probed once per process with a hook name that cannot exist (so
    /// the probe runs nothing of the repository's). Only a definitive answer is kept: any other failure is a fault, asked again.
    async fn hook_runner_available(&self) -> Result<bool, ScmFailure> {
        static SUPPORT: std::sync::Mutex<Option<bool>> = std::sync::Mutex::new(None);
        if let Some(known) = *SUPPORT.lock().unwrap_or_else(|e| e.into_inner()) {
            return Ok(known);
        }
        let options = RunOptions { protect_hook: true, ..RunOptions::default() };
        let git = &self.scm.git;
        let options = &options;
        let probe = |extra: Option<&'static str>| async move {
            let mut argv = vec!["hook", "run", "--ignore-missing"];
            argv.extend(extra);
            argv.push("mixdog-hook-probe");
            git.text(&self.cancel, self.root()?, &argv, options).await
        };
        let mut answer = probe(None).await;
        if let Err(failure) = &answer {
            let text = failure.to_string().to_lowercase();
            if text.contains("allow-unknown-hook-name") || text.contains("unknown hook event") {
                answer = probe(Some("--allow-unknown-hook-name")).await;
            }
        }
        let supported = match answer {
            Ok(_) => true,
            Err(failure) if failure.to_string().to_lowercase().contains("'hook' is not a git command") => false,
            Err(failure) => return Err(ScmFailure::git(format!("Could not check whether Git can run commit hooks: {}", failure.to_string().trim()))),
        };
        *SUPPORT.lock().unwrap_or_else(|e| e.into_inner()) = Some(supported);
        Ok(supported)
    }

    /// Which commit hooks this repository defines (`core.hooksPath` aware).
    async fn present_hooks(&self) -> Result<Vec<&'static str>, ScmFailure> {
        let dir = self.scm.git.outcome(&self.cancel, self.root()?, &["rev-parse", "--git-path", "hooks"], &RunOptions::default()).await?;
        let dir = dir.stdout_text();
        if dir.trim().is_empty() {
            return Ok(Vec::new());
        }
        let hooks_dir = self.root()?.join(dir.trim());
        on_lane(self.scm.lane, &self.cancel, move || COMMIT_HOOKS.iter().copied().filter(|name| executable_hook(&hooks_dir.join(name))).collect::<Vec<_>>())
            .await
    }

    /// `commit.cleanup`, read the way git reads it: exit 1 is "not set", any other failure is
    /// a config git could not read, and an unknown mode is refused in git's own words.
    async fn cleanup_mode(&self) -> Result<String, ScmFailure> {
        let probe = self.scm.git.outcome(&self.cancel, self.root()?, &["config", "--get", "commit.cleanup"], &RunOptions::default()).await?;
        match probe.code {
            Some(1) => return Ok("default".into()),
            Some(0) => {}
            _ => {
                return Err(ScmFailure::git(format!("Could not read commit.cleanup: {}", probe.stderr_text().trim())));
            }
        }
        let mode = probe.stdout_text().trim().to_owned();
        if mode.is_empty() {
            return Ok("default".into());
        }
        if !CLEANUP_MODES.contains(&mode.as_str()) {
            return Err(ScmFailure::git(format!("fatal: Invalid cleanup mode {mode}")));
        }
        Ok(mode)
    }

    async fn clean_message(&self, mode: &str, raw: &str) -> Result<String, ScmFailure> {
        if mode == "verbatim" {
            return Ok(if raw.ends_with('\n') { raw.to_owned() } else { format!("{raw}\n") });
        }
        let args: &[&str] = if mode == "strip" { &["stripspace", "--strip-comments"] } else { &["stripspace"] };
        let options = RunOptions { input: Some(raw.as_bytes().to_vec()), ..RunOptions::default() };
        self.scm.git.text(&self.cancel, self.root()?, args, &options).await
    }

    async fn head_commit(&self, root: &Path) -> Result<Option<String>, ScmFailure> {
        let found = self.scm.git.outcome(&self.cancel, root, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"], &RunOptions::default()).await?;
        Ok(found.success().then(|| found.stdout_text().trim().to_owned()))
    }

    async fn head_amend_metadata(&self, root: &Path, head: &str) -> Result<(Vec<String>, Vec<(String, String)>, String), ScmFailure> {
        let raw = self.scm.git.text(&self.cancel, root, &["cat-file", "commit", head], &RunOptions::read()).await?;
        Ok(parse_commit_object(&raw))
    }

    async fn write_through_scratch_index(
        &self,
        message: &str,
        specs: &[String],
        addable: &[String],
        amend: bool,
        expected_head: Option<&str>,
    ) -> Result<String, ScmFailure> {
        let root = self.root()?.to_path_buf();
        let git_dir = self.identity.git_dir.clone();
        // Config git validates before it runs anything is validated first too: an unusable
        // `commit.cleanup` must not cost a hook run.
        let cleanup = self.cleanup_mode().await?;
        ensure_no_index_lock(&git_dir)?;
        let hooks = self.hook_runner_available().await?;
        let present = self.present_hooks().await?;
        if !hooks && !present.is_empty() {
            return Err(ScmFailure::git(format!(
                "This Git cannot run commit hooks (git hook run needs Git 2.36 or newer), and this repository defines {}. Update Git, or remove the hook, then commit again.",
                present.join(", ")
            )));
        }
        // Only a repository that defines a hook running before the commit is watched for index
        // writes; without one, an entry that changes meanwhile belongs to somebody else.
        let watched = hooks && present.iter().any(|name| *name != "post-commit");
        let head = self.head_commit(&root).await?;
        Self::ensure_expected_head(head.as_deref(), expected_head)?;
        let reuse_message = amend && message.trim().is_empty();
        let (parents, author_env, raw_message) = if amend {
            let Some(head_sha) = head.as_deref() else {
                return Err(ScmFailure::refused("UNBORN_HEAD", "There is no commit to amend."));
            };
            let (parents, author_env, existing_message) = self.head_amend_metadata(&root, head_sha).await?;
            (parents, author_env, if reuse_message { existing_message } else { message.to_owned() })
        } else {
            (head.iter().cloned().collect(), Vec::new(), message.to_owned())
        };
        let prefixes: Vec<String> = specs.iter().map(|spec| comparable(spec).into_owned()).collect();
        let index_before = self.index_snapshot().await?;
        // A killed commit never ran its cleanup: every commit sweeps the dead processes' leftovers.
        self.scm.sweep_commit_scratch(&self.cancel).await?;
        let scratch_root = self.scm.commit_scratch_root().to_path_buf();
        let scratch = on_lane(self.scm.lane, &self.cancel, move || Scratch::create(&scratch_root)).await??;
        let index_file = scratch.0.join("commit.index");
        let scratch_options = RunOptions { index_file: Some(index_file.clone()), ..RunOptions::default() };
        let git = &self.scm.git;
        let read_tree: Vec<&str> = match &head {
            Some(head) => vec!["read-tree", head.as_str()],
            None => vec!["read-tree", "--empty"],
        };
        git.text(&self.cancel, &root, &read_tree, &scratch_options).await?;
        if !addable.is_empty() {
            // `--all` so a deleted selection records its removal, `--force` so a deliberately
            // selected ignored file is not skipped.
            let specs_literal: Vec<String> = addable.iter().map(|path| literal(path)).collect();
            let mut args = vec!["add", "--all", "--force", "--"];
            args.extend(specs_literal.iter().map(String::as_str));
            git.text(&self.cancel, &root, &args, &scratch_options).await?;
        }
        self.hook(&index_file, hooks, "pre-commit", &[], false).await?;
        let prepare_args: &[&str] = if reuse_message { &["commit", "HEAD"] } else { &["message"] };
        let edited = self.message_through_hooks(&index_file, hooks, &raw_message, prepare_args).await?;
        let effective_cleanup = if reuse_message && cleanup == "strip" { "whitespace" } else { cleanup.as_str() };
        let cleaned = self.clean_message(effective_cleanup, &edited).await?;
        let after = self.index_snapshot().await?;
        if watched {
            refuse_hook_index_writes(&prefixes, &index_before, &after)?;
        }
        if cleaned.trim().is_empty() {
            return Err(ScmFailure::invalid("message", "a commit message"));
        }
        let tree = git.text(&self.cancel, &root, &["write-tree"], &scratch_options).await?.trim().to_owned();
        let changed = self.committed_paths(head.as_deref(), &tree).await?;
        refuse_commit_reach(amend, reuse_message, &changed, &prefixes, specs, &index_before)?;
        // `commit-tree` signs only when asked, so `commit.gpgsign` is read here; a malformed
        // value fails exactly as it fails for `git commit`.
        let signed = git.run(&self.cancel, &root, &["config", "--bool", "--default", "false", "--get", "commit.gpgsign"]).await?.trim() == "true";
        let mut commit_args = vec!["commit-tree", tree.as_str()];
        if signed {
            commit_args.push("-S");
        }
        for parent in &parents {
            commit_args.extend(["-p", parent.as_str()]);
        }
        let commit_options =
            RunOptions { index_file: Some(index_file.clone()), extra_env: author_env, input: Some(cleaned.as_bytes().to_vec()), ..RunOptions::default() };
        let commit = git.text(&self.cancel, &root, &commit_args, &commit_options).await?.trim().to_owned();
        let subject = cleaned.lines().next().unwrap_or("").trim().to_owned();
        let reflog = if amend { format!("commit (amend): {subject}") } else { format!("commit{}: {subject}", if head.is_some() { "" } else { " (initial)" }) };
        // The old value is a compare-and-swap: a commit that landed underneath aborts instead
        // of being overwritten, and the empty value demands that an unborn branch still be.
        let old = head.clone().unwrap_or_default();
        if let Err(failure) = git.text(&self.cancel, &root, &["update-ref", "-m", &reflog, "HEAD", &commit, &old], &RunOptions::default()).await {
            if self.head_commit(&root).await? != head {
                return Err(ScmFailure::refused(
                    "REF_MOVED",
                    "Another commit landed on this branch while this one was being prepared. Nothing was committed — refresh Source Control and commit again.",
                ));
            }
            return Err(failure);
        }
        self.hook(&index_file, hooks, "post-commit", &[], true).await?;
        if !changed.is_empty() {
            self.refresh_committed_paths(&commit, &changed, &index_before, &scratch.0).await?;
        }
        let branch = git.outcome(&self.cancel, &root, &["symbolic-ref", "--short", "HEAD"], &RunOptions::default()).await?;
        let branch = branch.stdout_text().trim().to_owned();
        // Its removal (the copies of the index) is disk work too; a failed commit's happens as it is dropped.
        let _ = on_lane(self.scm.lane, &self.cancel, move || drop(scratch)).await;
        Ok(format!(
            "[{}{} {}] {subject}\n",
            if branch.is_empty() { "detached HEAD" } else { branch.as_str() },
            if parents.is_empty() { " (root-commit)" } else { "" },
            &commit[..commit.len().min(7)],
        ))
    }

    /// The message hooks git runs for `commit -m`, through the file git uses so a hook that
    /// rewrites `$1` is honoured.
    async fn message_through_hooks(&self, index_file: &Path, hooks: bool, message: &str, prepare_args: &[&str]) -> Result<String, ScmFailure> {
        if !hooks {
            return Ok(message.to_owned());
        }
        let path = self.identity.git_dir.join("COMMIT_EDITMSG");
        let text = if message.ends_with('\n') { message.to_owned() } else { format!("{message}\n") };
        let target = path.clone();
        on_lane(self.scm.lane, &self.cancel, move || std::fs::write(target, text)).await??;
        let file = path.to_string_lossy().into_owned();
        let mut argv = vec![file.as_str()];
        argv.extend_from_slice(prepare_args);
        self.hook(index_file, hooks, "prepare-commit-msg", &argv, false).await?;
        self.hook(index_file, hooks, "commit-msg", &[&file], false).await?;
        let read = path.clone();
        Ok(on_lane(self.scm.lane, &self.cancel, move || std::fs::read_to_string(read)).await??)
    }

    /// The paths a tree changes against HEAD: the commit's real reach.
    async fn committed_paths(&self, head: Option<&str>, tree: &str) -> Result<Vec<String>, ScmFailure> {
        let raw = match head {
            Some(head) => {
                let base = format!("{head}^{{tree}}");
                self.run(&["diff-tree", "-r", "--name-only", "-z", "--no-commit-id", &base, tree]).await?
            }
            None => self.run(&["ls-tree", "-r", "--name-only", "-z", tree]).await?,
        };
        Ok(nul_records(&raw).map(str::to_owned).collect())
    }

    async fn reset_copy_of_index(&self, commit: &str, refreshable: &[&String], index_path: &Path, staging: &Path) -> Result<Vec<u8>, String> {
        let (from, to) = (index_path.to_path_buf(), staging.to_path_buf());
        on_lane(self.scm.lane, &self.cancel, move || match std::fs::copy(&from, &to) {
            // A repository with no index file yet starts from an empty one.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
            other => other,
        })
        .await
        .map_err(|failure| failure.to_string())?
        .map_err(|error| error.to_string())?;
        let specs: Vec<String> = refreshable.iter().map(|path| literal(path)).collect();
        let mut args = vec!["reset", "--quiet", commit, "--"];
        args.extend(specs.iter().map(String::as_str));
        let options = RunOptions { index_file: Some(staging.to_path_buf()), ..RunOptions::default() };
        self.scm.git.text(&self.cancel, self.root().map_err(|failure| failure.to_string())?, &args, &options).await.map_err(|failure| failure.to_string())?;
        #[cfg(test)]
        commit_gate::between_read_and_replace(&self.identity.git_dir).await;
        let read = staging.to_path_buf();
        on_lane(self.scm.lane, &self.cancel, move || std::fs::read(read)).await.map_err(|failure| failure.to_string())?.map_err(|error| error.to_string())
    }

    /// Moves the user's index entries of the committed paths to the new commit: `index.lock` is created exclusively and held
    /// from the comparison to the publication, so a stage another process makes in between is never read and overwritten. A path
    /// is refreshed only while its entry still is what the commit was built from: anything staged underneath meanwhile is left
    /// alone and reported.
    async fn refresh_committed_paths(&self, commit: &str, changed: &[String], built_from: &HashMap<String, String>, scratch: &Path) -> Result<(), ScmFailure> {
        let short = &commit[..commit.len().min(7)];
        let refresh_failure = |paths: &[&String], detail: String| index_refresh_failure(short, paths, detail);
        let everything: Vec<&String> = changed.iter().collect();
        let index_path = self.identity.git_dir.join("index");
        let lock_path = self.identity.git_dir.join("index.lock");
        let committed = PathSet::from_paths(changed);
        let changed_norm: Vec<Cow<'_, str>> = changed.iter().map(|path| comparable(path)).collect();
        let taking = lock_path.clone();
        let created = on_lane(self.scm.lane, &self.cancel, move || std::fs::OpenOptions::new().write(true).create_new(true).open(&taking)).await?;
        let mut lock = match created {
            Ok(file) => Some(file),
            Err(error) => {
                return Err(refresh_failure(
                    &everything,
                    if error.kind() == std::io::ErrorKind::AlreadyExists {
                        // Somebody else's lock: it is left exactly where it is.
                        format!(
                            "another Git process took \"{}\" while this commit was being made; wait for it to finish, or delete that file if no Git process is running",
                            lock_path.display()
                        )
                    } else {
                        format!("{} could not be created: {error}", lock_path.display())
                    },
                ));
            }
        };
        let mut published = false;
        let outcome: Result<Vec<&String>, ScmFailure> = async {
            // The lock is held from here on: nothing can reach the index between this read and the replace below.
            let current = self.index_snapshot().await?;
            let (moved, refreshable) = partition_refreshable_paths(changed, &changed_norm, &committed, built_from, &current);
            if refreshable.is_empty() {
                return Ok(moved);
            }
            let refreshed = self.reset_copy_of_index(commit, &refreshable, &index_path, &scratch.join("refresh.index")).await;
            let updated = refreshed.map_err(|detail| refresh_failure(&refreshable, detail))?;
            // Every byte on disk and verified before anything is published.
            let (mut file, target) = (lock.take().expect("the lock is held"), index_path.clone());
            let source = lock_path.clone();
            let wrote = on_lane(self.scm.lane, &self.cancel, move || -> std::io::Result<()> {
                use std::io::Write;
                file.write_all(&updated)?;
                file.set_len(updated.len() as u64)?;
                file.sync_all()?;
                drop(file);
                std::fs::rename(&source, &target)
            })
            .await?;
            wrote.map_err(|error| refresh_failure(&refreshable, error.to_string()))?;
            published = true;
            Ok(moved)
        }
        .await;
        // Only ever the lock this call created: after the rename there is nothing of ours left.
        if !published {
            let gone = lock_path.clone();
            let _ = on_lane(self.scm.lane, &self.cancel, move || std::fs::remove_file(gone)).await;
        }
        let moved = outcome?;
        if !moved.is_empty() {
            return Err(ScmFailure::refused(
                "STAGED_UNDERNEATH",
                format!(
                    "Commit {short} was created. {} was staged again while it was being committed, so that entry was left exactly as it is — nothing staged has been overwritten. Refresh Source Control to see the current state.",
                    moved.iter().take(10).map(|p| p.as_str()).collect::<Vec<_>>().join(", ")
                ),
            ));
        }
        Ok(())
    }
}

fn index_refresh_failure(short: &str, paths: &[&String], detail: String) -> ScmFailure {
    let listed: Vec<String> = paths.iter().take(10).map(|p| (*p).clone()).collect();
    let recovery: Vec<String> = listed.iter().map(|p| format!("\"{}\"", literal(p))).collect();
    ScmFailure::refused(
        "INDEX_REFRESH_FAILED",
        format!(
            "Commit {short} was created, but the index entries for {} could not be refreshed: {detail}. Run \"git reset {short} -- {}\" to finish it{}",
            listed.join(", "),
            recovery.join(" "),
            if paths.len() > 10 { ", then the remaining paths the same way." } else { "." }
        ),
    )
}

fn refuse_selection(unknown: &[String], ambiguous: &[String], selected: &[(String, Option<&GitFileEntry>)], operation: &str) -> Result<(), ScmFailure> {
    if !unknown.is_empty() {
        return Err(not_in_repository(unknown));
    }
    if !ambiguous.is_empty() {
        return Err(ScmFailure::refused("PATH_AMBIGUOUS", format!("More than one file matches {}. Select it again from Source Control.", listed(ambiguous))));
    }
    let conflicted: Vec<String> = selected.iter().filter_map(|(_, entry)| entry.filter(|e| e.conflicted).map(|e| e.path.clone())).collect();
    if !conflicted.is_empty() {
        return Err(ScmFailure::refused("PATH_CONFLICTED", format!("Resolve the conflict in {} before committing it.", listed(&conflicted))));
    }
    if !operation.is_empty() {
        return Err(ScmFailure::refused("OPERATION_IN_PROGRESS", format!("A {operation} is in progress. Continue or abort it before committing files.")));
    }
    Ok(())
}

fn selection_specs(selected: Vec<(String, Option<&GitFileEntry>)>) -> Vec<String> {
    let mut specs: Vec<String> = Vec::new();
    for (path, entry) in selected {
        let primary = entry.map_or(path, |e| e.path.clone());
        if !specs.contains(&primary) {
            specs.push(primary);
        }
        if let Some(old) = entry.and_then(|e| e.old_path.clone())
            && !specs.contains(&old)
        {
            specs.push(old);
        }
    }
    specs
}

fn ensure_no_index_lock(git_dir: &Path) -> Result<(), ScmFailure> {
    let lock = git_dir.join("index.lock");
    match std::fs::symlink_metadata(&lock) {
        Ok(_) => Err(ScmFailure::refused(
            "INDEX_LOCK_HELD",
            format!(
                "Another Git process is using this repository, or an earlier one was interrupted: \"{}\" already exists. Nothing was committed — wait for that process to finish, or, if no Git process is running, delete \"{}\" and commit again.",
                lock.display(),
                lock.display()
            ),
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(ScmFailure::refused(
            "INDEX_LOCK_UNKNOWN",
            format!(
                "Git's index lock \"{}\" could not be checked, so another Git process using this repository cannot be ruled out: {error}. Nothing was committed — restore access to that file, then commit again.",
                lock.display()
            ),
        )),
    }
}

fn refuse_hook_index_writes(prefixes: &[String], before: &HashMap<String, String>, after: &HashMap<String, String>) -> Result<(), ScmFailure> {
    let touched: Vec<String> = after
        .iter()
        .filter(|(path, entry)| before.get(*path) != Some(entry))
        .map(|(path, _)| path.clone())
        .chain(before.keys().filter(|path| !after.contains_key(*path)).cloned())
        .collect();
    let strays = outside(prefixes, touched);
    if strays.is_empty() {
        return Ok(());
    }
    Err(ScmFailure::refused(
        "HOOK_TOUCHED_INDEX",
        format!(
            "A commit hook changed the staged entry for {}, which was not selected. Nothing was committed; review the index before retrying.",
            listed(&strays)
        ),
    ))
}

/// What the commit's tree may change: something unless amending with a new message, nothing outside the selection, and no
/// staged entry the selection would remove.
fn refuse_commit_reach(
    amend: bool,
    reuse_message: bool,
    changed: &[String],
    prefixes: &[String],
    specs: &[String],
    index_before: &HashMap<String, String>,
) -> Result<(), ScmFailure> {
    if !amend && changed.is_empty() {
        return Err(ScmFailure::refused(
            "NOTHING_TO_COMMIT",
            "Nothing to commit: the selected files already match the last commit. Refresh Source Control and try again.",
        ));
    }
    if amend && changed.is_empty() && reuse_message {
        return Err(ScmFailure::refused(
            "NOTHING_TO_COMMIT",
            "Nothing to amend: the selected files already match the last commit, and no new commit message was given.",
        ));
    }
    let strays = outside(prefixes, changed.iter().cloned());
    if !strays.is_empty() {
        return Err(ScmFailure::refused(
            "HOOK_STAGED_OTHERS",
            format!("A commit hook staged {}, which was not selected. Nothing was committed.", listed(&strays)),
        ));
    }
    let collisions = colliding_staged_paths(specs, changed, index_before);
    if !collisions.is_empty() {
        return Err(ScmFailure::refused(
            "STAGED_PATH_CONFLICT",
            format!("Cannot include the selected paths without removing unchecked staged entry {}. Include or unstage it first.", listed(&collisions)),
        ));
    }
    Ok(())
}
