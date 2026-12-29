//! The folder-level checks and clean-ups a removal rests on (Node `manager.mjs` helpers and
//! `file-recovery.mjs`): git's own registration of a checkout and retained editor-recovery
//! stores. The sync functions are bodies of lane jobs; the `Worktrees` methods run them there.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::path::Path;
use std::path::PathBuf;

use mixdog_protocol::RemovalRemnant;
use mixdog_workspace::pathguard::canonical_path;
use mixdog_workspace::pathguard::is_within;
use sha2::Digest;
use sha2::Sha256;
use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;
use crate::locks::path_key;
use crate::repo::on_lane;
use crate::worktree::errors;
use crate::worktree::isolated::ISOLATED_STORE_DIR;
use crate::worktree::isolated::REPO_MARKER;
use crate::worktree::manager::GitWorktree;
use crate::worktree::manager::Worktrees;
use crate::worktree::registry::STORE_DIR;
use crate::worktree::registry::WorktreeRecord;

const EDITOR_RECOVERY: &str = "editor-recovery";

/// A directory git can run in for this record's repository.
pub(crate) fn repo_cwd(record: &WorktreeRecord) -> PathBuf {
    let project = PathBuf::from(&record.project_path);
    if project.exists() { project } else { PathBuf::from(&record.repo_common_dir) }
}

/// True only when `path` is known not to exist: an unreadable location is not "gone", nor is one whose drive or share is away,
/// which answers "not found" as well. What tells them apart is a parent that can be read.
pub(crate) fn is_gone(path: &Path) -> bool {
    let absent = |error: &std::io::Error| matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory);
    if !std::fs::symlink_metadata(path).is_err_and(|error| absent(&error)) {
        return false;
    }
    for parent in path.ancestors().skip(1) {
        match std::fs::metadata(parent) {
            Ok(_) => return true,
            // A link or mount point that leads nowhere is still there itself.
            Err(error) if absent(&error) && std::fs::symlink_metadata(parent).is_err() => {}
            Err(_) => return false,
        }
    }
    false
}

/// [`is_gone`] for a checkout in a store of Mixdog's own: only while `mark`, a file that store alone holds, is there. Of a volume that is
/// not mounted an empty folder can stay behind, in which nothing is.
pub(crate) fn is_gone_from(mark: &Path, checkout: &Path) -> bool {
    mark.is_file() && is_gone(checkout)
}

/// The mark of the managed worktrees' store.
pub(crate) fn store_mark(data_dir: &Path) -> PathBuf {
    data_dir.join(STORE_DIR).join("registry.json")
}

/// The mark of the folder an isolated worker's checkout lies in.
pub(crate) fn isolated_mark(checkout: &Path) -> PathBuf {
    checkout.with_file_name(REPO_MARKER)
}

/// A linked-worktree admin dir with the checkout its `gitdir` points at.
#[derive(Clone, Debug)]
pub(crate) struct AdminRegistration {
    pub admin: PathBuf,
    pub worktree_path: PathBuf,
}

/// The repository's `<common dir>/worktrees/<name>` admin dirs; unreadable ones are skipped.
pub(crate) fn admin_registrations(common_dir: &Path) -> Vec<AdminRegistration> {
    let root = common_dir.join("worktrees");
    let Ok(names) = std::fs::read_dir(&root) else { return Vec::new() };
    let mut out = Vec::new();
    for name in names.filter_map(|e| e.ok()) {
        let admin = name.path();
        let Ok(text) = std::fs::read_to_string(admin.join("gitdir")) else { continue };
        let gitdir = text.lines().next().unwrap_or("").trim().to_owned();
        if gitdir.is_empty() {
            continue;
        }
        let worktree_path = Path::new(&gitdir).parent().map(Path::to_path_buf).unwrap_or_default();
        out.push(AdminRegistration { admin, worktree_path });
    }
    out
}

/// Drops the git admin dir of a registration whose checkout is definitely gone. A `locked`
/// registration stays unless `allow_locked`. `mark`: that of its store.
pub(crate) fn prune_registration(mark: &Path, common_dir: &Path, worktree_path: &Path, allow_locked: bool) -> bool {
    if !is_gone_from(mark, worktree_path) {
        return false;
    }
    let mut pruned = false;
    // `samePath`: git records the real path, the record may spell it through a link or junction.
    let wanted = path_key(&canonical_path(worktree_path));
    for registration in admin_registrations(common_dir) {
        if path_key(&canonical_path(&registration.worktree_path)) != wanted {
            continue;
        }
        if !allow_locked && !is_gone(&registration.admin.join("locked")) {
            continue;
        }
        if std::fs::remove_dir_all(&registration.admin).is_ok() {
            pruned = true;
        }
    }
    pruned
}

/// The admin dir of the one registration of the checkout at `worktree_path`; none when there are several.
pub(crate) fn registration_of(common_dir: &Path, worktree_path: &Path) -> Option<PathBuf> {
    let wanted = path_key(&canonical_path(worktree_path));
    let mut of_it = admin_registrations(common_dir).into_iter().filter(|r| path_key(&canonical_path(&r.worktree_path)) == wanted);
    of_it.next().filter(|_| of_it.next().is_none()).map(|r| r.admin)
}

/// The unlocked registrations of checkouts in Mixdog's own stores whose folder is gone. Anybody else's keep their HEAD and their
/// staged files in the registration, and are not Mixdog's to drop.
pub(crate) fn own_gone_registrations(common_dir: &Path, data_dir: &Path) -> Vec<AdminRegistration> {
    let [managed, isolated] = [STORE_DIR, ISOLATED_STORE_DIR].map(|store| canonical_path(&data_dir.join(store)));
    let mark = |checkout: &Path| {
        let at = canonical_path(checkout);
        if is_within(&managed, &at) { Some(store_mark(data_dir)) } else { is_within(&isolated, &at).then(|| isolated_mark(checkout)) }
    };
    admin_registrations(common_dir)
        .into_iter()
        .filter(|r| mark(&r.worktree_path).is_some_and(|mark| is_gone_from(&mark, &r.worktree_path)) && is_gone(&r.admin.join("locked")))
        .collect()
}

/// Drops them; the checkouts they were of.
pub(crate) fn prune_own_registrations(common_dir: &Path, data_dir: &Path) -> Vec<PathBuf> {
    let mut gone = own_gone_registrations(common_dir, data_dir);
    gone.retain(|r| std::fs::remove_dir_all(&r.admin).is_ok());
    gone.into_iter().map(|r| r.worktree_path).collect()
}

/// After the last worktree of a repository is gone, its empty store folder goes (rmdir only,
/// so another checkout or owner lease keeps it).
pub(crate) fn prune_empty_root(root: &Path) {
    for dir in [root.join(".owners"), root.join(crate::worktree::trash::TRASH_DIR), root.to_path_buf()] {
        let _ = std::fs::remove_dir(dir);
    }
}

fn resolved_text(path: &Path) -> String {
    path.components().collect::<PathBuf>().to_string_lossy().into_owned()
}

/// What the file host does under [`Worktrees::with_recovery_store`]; write and restore need a
/// ready checkout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryAction {
    Write,
    Restore,
    Inspect,
    Discard,
}

struct Scope {
    root: PathBuf,
    directory: PathBuf,
}

/// The record's editor-recovery store descriptors, validated; `None` when one is malformed. A store is
/// `<editor-recovery>/<digest of its root>`: Node's (`<userData>/editor-recovery`), or the core's own
/// `journals` folder.
fn recovery_scopes(record: &WorktreeRecord, journals: &Path) -> Option<Vec<Scope>> {
    let Some(stores) = record.extra.get("editorRecoveryStores") else { return Some(Vec::new()) };
    let list = stores.as_array().filter(|list| list.len() <= 64)?;
    let checkout = PathBuf::from(&record.path);
    let mut scopes = Vec::new();
    for item in list {
        let root = PathBuf::from(item.get("root")?.as_str()?);
        let directory = PathBuf::from(item.get("directory")?.as_str()?);
        let digest: String = Sha256::digest(resolved_text(&root).as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        let valid = root.is_absolute()
            && directory.is_absolute()
            && mixdog_workspace::pathguard::is_within(&checkout, &root)
            && directory.parent().is_some_and(|parent| parent.file_name().is_some_and(|n| n == EDITOR_RECOVERY) || parent == journals)
            && directory.file_name().is_some_and(|n| *n == *digest);
        if !valid {
            return None;
        }
        scopes.push(Scope { root, directory });
    }
    Some(scopes)
}

/// A store is empty when every existing ancestor is a plain directory and nothing is in it;
/// anything unreadable or unknown is retained.
fn store_is_empty(scope: &Scope) -> bool {
    let Some(parent) = scope.directory.parent() else { return false };
    let chain = [parent.parent(), Some(parent), Some(scope.directory.as_path())];
    for directory in chain.into_iter().flatten() {
        match std::fs::symlink_metadata(directory) {
            Ok(info) => {
                let real = mixdog_workspace::pathguard::canonical(directory).ok();
                if !info.is_dir() || info.file_type().is_symlink() || real.as_deref().map(resolved_text) != Some(resolved_text(directory)) {
                    return false;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return false,
        }
    }
    match std::fs::read_dir(&scope.directory) {
        Ok(mut entries) => entries.next().is_none(),
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

/// An old descriptor may still name Electron's profile after migration moved its journals.
/// Keep the descriptor unchanged, but check both migration destinations before pruning it.
fn store_is_clear(scope: &Scope, journals: &Path) -> bool {
    let Some(digest) = scope.directory.file_name() else { return false };
    let mut directories = vec![scope.directory.clone(), journals.join(digest)];
    if let Some(data) = journals.parent() {
        directories.push(data.join("desktop").join(EDITOR_RECOVERY).join(digest));
    }
    directories.sort();
    directories.dedup();
    directories.into_iter().all(|directory| store_is_empty(&Scope { root: scope.root.clone(), directory }))
}

/// The first retained store's root, `Err(path)` of the record when its descriptors are malformed.
fn retained_store(record: &WorktreeRecord, journals: &Path) -> Option<String> {
    match recovery_scopes(record, journals) {
        None => Some(record.path.clone()),
        Some(scopes) => scopes.iter().find(|scope| !store_is_clear(scope, journals)).map(|scope| scope.root.to_string_lossy().into_owned()),
    }
}

/// `{kind, path?, error?}` as the records keep what a removal left behind.
pub(crate) fn remnant(kind: &str, path: Option<&str>, error: Option<&str>) -> RemovalRemnant {
    RemovalRemnant { kind: kind.into(), path: path.map(str::to_owned), name: None, error: error.map(str::to_owned) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_prune_drops_only_the_admin_dir_of_a_gone_unlocked_checkout() {
        let dir = crate::golden_tests::real_tempdir();
        let common = dir.path().join("common");
        let gone = dir.path().join("gone");
        let admin = common.join("worktrees").join("a");
        std::fs::create_dir_all(&admin).unwrap();
        std::fs::write(admin.join("gitdir"), format!("{}\n", gone.join(".git").display())).unwrap();
        std::fs::write(admin.join("locked"), "").unwrap();
        let data = dir.path().join("data");
        let mark = store_mark(&data);
        std::fs::create_dir_all(mark.parent().unwrap()).unwrap();
        assert!(!prune_registration(&mark, &common, &gone, true), "the empty folder of a volume that is away knows nothing");
        std::fs::write(&mark, "{}").unwrap();
        assert!(!prune_registration(&mark, &common, &gone, false), "locked stays");
        assert!(prune_registration(&mark, &common, &gone, true));
        assert!(!admin.exists());
        std::fs::create_dir_all(&gone).unwrap();
        assert!(!prune_registration(&mark, &common, &gone, true), "an existing checkout is never pruned");
        let mount = dir.path().join("mount");
        crate::golden_tests::link_dir(&gone, &mount);
        assert!(is_gone(&mount.join("checkout")));
        std::fs::remove_dir(&gone).unwrap();
        assert!(!is_gone(&mount.join("checkout")), "a volume that is away says nothing of what is on it");
    }

    #[test]
    fn a_legacy_descriptor_retains_journals_before_and_after_runtime_adoption() {
        let dir = crate::golden_tests::real_tempdir();
        let checkout = dir.path().join("co");
        let root = checkout.join("proj");
        let digest: String = Sha256::digest(resolved_text(&root).as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        let old = dir.path().join("electron-profile").join(EDITOR_RECOVERY).join(&digest);
        let data = dir.path().join("data");
        let journals = data.join(mixdog_workspace::recovery::JOURNALS_DIR);
        let staged = data.join("desktop").join(EDITOR_RECOVERY).join(&digest);
        let current = journals.join(&digest);
        let mut record = crate::worktree::registry::test_record(&checkout);
        record.extra.insert("editorRecoveryStores".into(), serde_json::json!([{ "root": root, "directory": old }]));
        let descriptor = record.extra.clone();
        std::fs::create_dir_all(&staged).unwrap();
        std::fs::write(staged.join("journal"), "pending recovery").unwrap();
        assert!(!old.exists());
        assert_eq!(retained_store(&record, &journals), Some(root.to_string_lossy().into_owned()));
        std::fs::create_dir_all(&journals).unwrap();
        std::fs::rename(&staged, &current).unwrap();
        assert_eq!(retained_store(&record, &journals), Some(root.to_string_lossy().into_owned()));
        std::fs::remove_file(current.join("journal")).unwrap();
        assert_eq!(retained_store(&record, &journals), None);
        assert_eq!(record.extra, descriptor, "probing must not expand persisted descriptors");
    }

    #[test]
    fn a_store_with_any_entry_is_retained_and_a_missing_one_is_clear() {
        let dir = crate::golden_tests::real_tempdir();
        let checkout = dir.path().join("co");
        let root = checkout.join("proj");
        let digest: String = Sha256::digest(resolved_text(&root).as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
        let store = dir.path().join("data").join(EDITOR_RECOVERY).join(digest);
        let mut record = crate::worktree::registry::test_record(&checkout);
        record.extra.insert("editorRecoveryStores".into(), serde_json::json!([{ "root": root, "directory": store }]));
        assert_eq!(retained_store(&record, &dir.path().join("data").join(mixdog_workspace::recovery::JOURNALS_DIR)), None);
        std::fs::create_dir_all(&store).unwrap();
        assert_eq!(retained_store(&record, &dir.path().join("data").join(mixdog_workspace::recovery::JOURNALS_DIR)), None, "an empty store is clear");
        std::fs::write(store.join("journal"), "x").unwrap();
        assert!(retained_store(&record, &dir.path().join("data").join(mixdog_workspace::recovery::JOURNALS_DIR)).is_some());
        record.extra.insert("editorRecoveryStores".into(), serde_json::json!([{ "root": root, "directory": dir.path() }]));
        assert_eq!(
            retained_store(&record, &dir.path().join("data").join(mixdog_workspace::recovery::JOURNALS_DIR)),
            Some(record.path.clone()),
            "a malformed descriptor retains"
        );
    }
}

impl Worktrees {
    /// git's registration of the record's checkout, if any: the listed paths are canonical, so
    /// the record's is compared canonical too (`samePath`).
    pub(crate) async fn registration_for(&self, record: &WorktreeRecord, cancel: &CancellationToken) -> Result<Option<GitWorktree>, ScmFailure> {
        let wanted = path_key(&self.canonical_paths(vec![PathBuf::from(&record.path)], cancel).await?[0]);
        Ok(self.list_git_worktrees(&repo_cwd(record), cancel).await?.into_iter().find(|row| path_key(Path::new(&row.path)) == wanted))
    }

    pub(crate) async fn prune_registration(&self, record: &WorktreeRecord, allow_locked: bool, cancel: &CancellationToken) -> Result<bool, ScmFailure> {
        let (mark, common, path) = (store_mark(self.data_dir()), PathBuf::from(&record.repo_common_dir), PathBuf::from(&record.path));
        on_lane(self.scm().lane, cancel, move || prune_registration(&mark, &common, &path, allow_locked)).await
    }

    /// Whether `path`, a managed checkout or something in it, is known not to exist.
    pub(crate) fn is_gone(&self, path: &Path) -> bool {
        is_gone_from(&store_mark(self.data_dir()), path)
    }

    pub(crate) async fn prune_empty_repo_root(&self, repo_common_dir: &str, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let key = path_key(Path::new(repo_common_dir));
        if self.all_records(cancel).await?.iter().any(|r| path_key(Path::new(&r.repo_common_dir)) == key) {
            return Ok(());
        }
        let root = crate::worktree::names::managed_root(self.data_dir(), Path::new(repo_common_dir));
        on_lane(self.scm().lane, cancel, move || prune_empty_root(&root)).await
    }

    /// File-host seam (Node `withWorktreeRecoveryStore`): records the host-owned journal scope
    /// on the worktree containing `root` before the journal is prepared, and holds the
    /// repository lock every removal takes through `run`. The descriptor survives daemon exit
    /// and startup reconcile. A root outside any managed checkout runs as an ordinary project,
    /// unless it lies in the managed store itself (a checkout that vanished).
    pub async fn with_recovery_store<T, F, Fut>(
        &self,
        root: &Path,
        directory: &Path,
        action: RecoveryAction,
        run: F,
        cancel: &CancellationToken,
    ) -> Result<T, ScmFailure>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<T, ScmFailure>>,
    {
        let contained = self.all_records(cancel).await?.into_iter().find(|r| mixdog_workspace::pathguard::is_within(Path::new(&r.path), root));
        let Some(entry) = contained else {
            let (store, wanted) = (self.data_dir().join(crate::worktree::registry::STORE_DIR), root.to_path_buf());
            let inside = on_lane(self.scm().lane, cancel, move || {
                let canonical = mixdog_workspace::pathguard::canonical(&store).ok();
                [Some(store), canonical].into_iter().flatten().any(|s| mixdog_workspace::pathguard::is_within(&s, &wanted))
            })
            .await?;
            if inside {
                return Err(errors::missing(None, None, Some(root.to_string_lossy().into_owned())));
            }
            return run().await;
        };
        let opened = self.scm().open(&repo_cwd(&entry), cancel).await?;
        let _lock = opened.lock_repository().await?;
        let needs_ready = matches!(action, RecoveryAction::Write | RecoveryAction::Restore);
        let Some(record) = self.record(cancel, &entry.id).await?.filter(|r| !(needs_ready && r.state != "ready")) else {
            return Err(errors::missing(Some(entry.id.clone()), None, None));
        };
        self.add_recovery_store(record, root, directory, cancel).await?;
        run().await
    }

    /// Records the descriptor of the `root`/`directory` journal scope on `record`, pruning verifiably clear ones when the record is full.
    async fn add_recovery_store(&self, mut record: WorktreeRecord, root: &Path, directory: &Path, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let descriptor = serde_json::json!({ "root": root, "directory": directory });
        let mut probe = record.clone();
        probe.extra.insert("editorRecoveryStores".into(), serde_json::json!([descriptor]));
        let unusable = || errors::file_recovery(record.id.clone(), record.path.clone(), record.path.clone());
        let journals = self.journals();
        if recovery_scopes(&probe, &journals).is_none() {
            return Err(unusable());
        }
        let Some(scopes) = recovery_scopes(&record, &journals) else { return Err(unusable()) };
        let known = scopes.iter().any(|s| s.root == root && s.directory == directory);
        if !known {
            let mut stores = record.extra.get("editorRecoveryStores").and_then(|v| v.as_array().cloned()).unwrap_or_default();
            if stores.len() >= 64 {
                // Only descriptors of verifiably empty or missing stores may be pruned.
                let probe = record.clone();
                let journals = journals.clone();
                let kept = on_lane(self.scm().lane, cancel, move || {
                    recovery_scopes(&probe, &journals)
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|s| !store_is_clear(s, &journals))
                        .map(|s| serde_json::json!({ "root": s.root, "directory": s.directory }))
                        .collect::<Vec<_>>()
                })
                .await?;
                stores = kept;
                if stores.len() >= 64 {
                    return Err(unusable());
                }
            }
            stores.push(descriptor);
            record.extra.insert("editorRecoveryStores".into(), serde_json::Value::Array(stores));
            self.put_record(cancel, record).await?;
        }
        Ok(())
    }

    /// The core's own journal stores (`mixdog_workspace::recovery::JOURNALS_DIR` of the data dir).
    fn journals(&self) -> PathBuf {
        self.data_dir().join(mixdog_workspace::recovery::JOURNALS_DIR)
    }

    /// `WORKTREE_FILE_RECOVERY` while retained editor-recovery records exist (force does not matter).
    pub async fn assert_recovery_stores_clear(&self, record: &WorktreeRecord, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        if record.extra.get("editorRecoveryStores").is_none_or(|v| v.as_array().is_some_and(Vec::is_empty)) {
            return Ok(());
        }
        let (probe, journals) = (record.clone(), self.journals());
        match on_lane(self.scm().lane, cancel, move || retained_store(&probe, &journals)).await? {
            Some(root) => Err(errors::file_recovery(record.id.clone(), record.path.clone(), root)),
            None => Ok(()),
        }
    }
}
