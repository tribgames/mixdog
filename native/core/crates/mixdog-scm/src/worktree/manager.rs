//! Managed worktrees: create, snapshot, list, remove, prune and merge. Every mutation runs
//! under the repository's whole-repository write lock and revalidates only what it needs from
//! git; refusals are the typed ones of [`crate::worktree::errors`].

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use mixdog_workspace::pathguard::canonical_path;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::engine::Repo;
use crate::engine::Scm;
use crate::error::ScmFailure;
use crate::git::RunOptions;
use crate::inspect::status::path_text;
use crate::locks::path_key;
use crate::repo::on_lane;
use crate::repo::operation_in_progress;
use crate::repo::operation_verb;
use crate::worktree::errors;
use crate::worktree::include;
use crate::worktree::merge::MergeResult;
use crate::worktree::names;
use crate::worktree::now_ms;
use crate::worktree::ownership::Owner;
use crate::worktree::registry::Registry;
use crate::worktree::registry::WorktreeRecord;
use crate::worktree::settings::SettingsSource;
use crate::worktree::settings::WorktreeSettings;
use crate::worktree::snapshots::SnapshotLedger;

/// Who is alive and who keeps what, as the session layer knows it.
pub trait Retention: Send + Sync {
    /// A live session or a running lease holder.
    fn owner_live(&self, record: &WorktreeRecord) -> bool;
    /// The session store still keeps the owning session.
    fn retained(&self, record: &WorktreeRecord) -> bool;
}

/// Repository facts every managed operation starts from.
#[derive(Clone, Debug)]
pub struct RepoFacts {
    pub project_path: PathBuf,
    pub top_level: PathBuf,
    pub common_dir: PathBuf,
    pub head: String,
    pub current_branch: Option<String>,
}

/// One line of `git worktree list`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitWorktree {
    pub path: String,
    pub head: String,
    pub branch: Option<String>,
    pub detached: bool,
    pub prunable: bool,
    /// The lock reason (empty for a lock without one); `None` when not locked.
    pub locked: Option<String>,
}

pub fn parse_worktree_list(text: &str) -> Vec<GitWorktree> {
    let mut rows = Vec::new();
    let mut current: Option<GitWorktree> = None;
    for field in text.split('\0') {
        if field.is_empty() {
            rows.extend(current.take());
            continue;
        }
        if let Some(path) = field.strip_prefix("worktree ") {
            rows.extend(current.take());
            current = Some(GitWorktree { path: path.to_owned(), head: String::new(), branch: None, detached: false, prunable: false, locked: None });
        } else if let Some(row) = current.as_mut() {
            if let Some(head) = field.strip_prefix("HEAD ") {
                row.head = head.to_owned();
            } else if let Some(branch) = field.strip_prefix("branch ") {
                row.branch = Some(branch.strip_prefix("refs/heads/").unwrap_or(branch).to_owned());
            } else if field == "detached" {
                row.detached = true;
            } else if field.starts_with("prunable") {
                row.prunable = true;
            } else if field == "locked" || field.starts_with("locked ") {
                row.locked = Some(field.strip_prefix("locked ").unwrap_or("").to_owned());
            }
        }
    }
    rows.extend(current);
    rows
}

#[derive(Clone, Debug, Default)]
pub struct CreateRequest {
    pub project_path: PathBuf,
    pub session_id: String,
    pub tx_id: String,
    pub name_hint: String,
    pub base_branch: Option<String>,
    /// An exact branch name (`create` makes it; otherwise it must exist).
    pub branch: Option<String>,
    pub existing_branch: bool,
    pub start_commit: Option<String>,
    /// The user confirmed a repository over the size threshold.
    pub confirm_large: bool,
    /// What to do with the project folder's uncommitted changes: `ask` (refuse while there are
    /// any), `leave`, `carry`; `None` leaves them unexamined.
    pub carry: Option<String>,
    /// The runtime of the owning session, bound by the owner lease.
    pub runtime_token: String,
}

/// A created worktree and what creation did.
#[derive(Clone, Debug)]
pub struct Created {
    pub record: WorktreeRecord,
    /// `{root, copied, linked, skipped}`: what the first turn tells the agent.
    pub prepared: Value,
    /// `{mode: carried|left, count, recoveryRef?}` for the project folder's changes.
    pub changes: Option<Value>,
}

impl Created {
    /// The entry plus `prepared` and `changes`, as `createManagedWorktree` returns it.
    pub fn to_json(&self) -> Value {
        let mut out = entry_json(&self.record);
        out["prepared"] = self.prepared.clone();
        if let Some(changes) = &self.changes {
            out["changes"] = changes.clone();
        }
        out
    }
}

pub struct Worktrees {
    scm: Arc<Scm>,
    registry: Arc<Registry>,
    data_dir: PathBuf,
    ledger: Arc<SnapshotLedger>,
    settings: Option<Arc<dyn SettingsSource>>,
    activity: Option<Arc<crate::worktree::activity::Activity>>,
    cleanups: Vec<Arc<dyn crate::worktree::removal::RootCleanup>>,
    sizes: Arc<crate::worktree::disk::SizeCache>,
    freed: Arc<std::sync::atomic::AtomicU64>,
    folder_users: std::sync::Mutex<Option<Arc<dyn crate::worktree::idle::FolderUsers>>>,
    looked: crate::worktree::looked::Looked,
    /// How many checkouts the idle limits had git and the files asked of.
    #[cfg(test)]
    pub(crate) looks: std::sync::atomic::AtomicUsize,
    /// How many were searched for reproducible folders.
    #[cfg(test)]
    pub(crate) searches: std::sync::atomic::AtomicUsize,
}

/// The public shape of a record.
pub fn entry_json(record: &WorktreeRecord) -> Value {
    let mut entry = json!({
        "id": record.id,
        "repoCommonDir": record.repo_common_dir,
        "projectPath": record.project_path,
        "path": record.path,
        "branch": record.branch,
        "baseCommit": record.base_commit,
        "createdAt": record.created_at,
        "ownerSessionId": record.owner_session_id,
        "state": record.state,
        "projectSubdir": record.extra.get("projectSubdir").cloned().unwrap_or_else(|| json!("")),
        "mergeTarget": record.merge_target,
        "warnings": record.extra.get("warnings").cloned().unwrap_or_else(|| json!([])),
        "disposable": record.extra.get("disposable") == Some(&Value::Bool(true)),
    });
    if record.extra.get("kind").and_then(Value::as_str) == Some("snapshot") {
        entry["kind"] = json!("snapshot");
        entry["holderSessionId"] = record.extra.get("holderSessionId").cloned().unwrap_or(Value::Null);
    }
    entry
}

fn tracked_warnings(tracked: &crate::worktree::disk::Tracked) -> Vec<String> {
    if tracked.submodules { vec!["submodules".to_owned()] } else { Vec::new() }
}

fn validate_create_request(request: &CreateRequest) -> Result<(), ScmFailure> {
    if request.start_commit.is_some() && (request.existing_branch || request.branch.is_none()) {
        return Err(ScmFailure::invalid("startCommit", "a new exact branch only"));
    }
    if !matches!(request.carry.as_deref(), None | Some("ask" | "leave" | "carry")) {
        return Err(ScmFailure::invalid("carryChanges", "ask, leave or carry"));
    }
    Ok(())
}

fn project_subdir(facts: &RepoFacts) -> String {
    facts.project_path.strip_prefix(&facts.top_level).map(|rel| rel.to_string_lossy().replace('\\', "/")).unwrap_or_default()
}

/// The `creating` record of a read-only snapshot, before git makes the checkout.
fn snapshot_record(facts: &RepoFacts, slug: &str, path: &Path, commit: &str, holder_id: &str, tx_id: &str) -> WorktreeRecord {
    let mut record = WorktreeRecord {
        id: slug.to_owned(),
        repo_common_dir: path_text(&facts.common_dir),
        project_path: path_text(&facts.project_path),
        path: path_text(path),
        branch: None,
        base_commit: Some(commit.to_owned()),
        created_at: now_ms(),
        owner_session_id: None,
        state: "creating".into(),
        merge_target: None,
        shared_session_ids: Vec::new(),
        extra: Default::default(),
    };
    record.extra.insert("kind".into(), json!("snapshot"));
    record.extra.insert("holderSessionId".into(), json!(holder_id));
    record.extra.insert("txId".into(), json!(tx_id));
    // No branch of its own: nothing is ever deleted from refs/heads.
    record.extra.insert("existingBranch".into(), json!(true));
    record.extra.insert("exactBranch".into(), json!(false));
    record.extra.insert("disposable".into(), json!(true));
    record.extra.insert("resources".into(), json!({ "worktree": null, "lock": null, "owner": null, "includes": [] }));
    record
}

/// The `creating` record of a branch worktree, before git makes the checkout.
fn creating_record(
    request: &CreateRequest,
    facts: &RepoFacts,
    slug: &str,
    branch: &str,
    path: &Path,
    base_commit: &str,
    warnings: Vec<String>,
) -> WorktreeRecord {
    let mut record = WorktreeRecord {
        id: slug.to_owned(),
        repo_common_dir: path_text(&facts.common_dir),
        project_path: path_text(&facts.project_path),
        path: path_text(path),
        branch: Some(branch.to_owned()),
        base_commit: Some(base_commit.to_owned()),
        created_at: now_ms(),
        owner_session_id: Some(request.session_id.clone()),
        state: "creating".into(),
        // An existing branch has no base it branched from: it merges where a merge first
        // takes it (recorded then).
        merge_target: if request.existing_branch { None } else { request.base_branch.clone().or_else(|| facts.current_branch.clone()) },
        shared_session_ids: Vec::new(),
        extra: Default::default(),
    };
    record.extra.insert("txId".into(), json!(request.tx_id));
    record.extra.insert("existingBranch".into(), json!(request.existing_branch));
    record.extra.insert("exactBranch".into(), json!(request.branch.is_some()));
    record.extra.insert("projectSubdir".into(), json!(project_subdir(facts)));
    record.extra.insert("disposable".into(), json!(false));
    record.extra.insert("warnings".into(), json!(warnings));
    record.extra.insert("resources".into(), json!({ "worktree": null, "lock": null, "owner": null, "includes": [] }));
    record
}

pub(crate) fn is_snapshot(record: &WorktreeRecord) -> bool {
    record.extra.get("kind").and_then(Value::as_str) == Some("snapshot")
}

/// The user asked to keep it: no automatic removal takes it.
pub(crate) fn is_pinned(record: &WorktreeRecord) -> bool {
    record.extra.get("pinned") == Some(&Value::Bool(true))
}

/// The snapshot `holder` made in transaction `tx`.
fn is_snapshot_of(record: &WorktreeRecord, holder: &str, tx: &str) -> bool {
    is_snapshot(record)
        && record.extra.get("txId").and_then(Value::as_str) == Some(tx)
        && record.extra.get("holderSessionId").and_then(Value::as_str) == Some(holder)
}

/// The owner lease of the session a creation is for.
fn request_owner(request: &CreateRequest) -> Owner {
    Owner { session_id: request.session_id.clone(), runtime_token: request.runtime_token.clone(), pid: Some(std::process::id()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Named(&'static str);

    #[async_trait::async_trait]
    impl crate::worktree::removal::RootCleanup for Named {
        fn name(&self) -> &str {
            self.0
        }

        async fn run(&self, _root: &Path, _entry_id: &str) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn the_porcelain_list_names_branch_detached_and_prunable_rows() {
        let rows = parse_worktree_list(
            "worktree /r\0HEAD aaa\0branch refs/heads/main\0\0worktree /w/x\0HEAD bbb\0detached\0prunable gitdir file points to non-existent location\0\0",
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].branch.as_deref(), Some("main"));
        assert!(rows[1].detached && rows[1].prunable);
    }

    #[test]
    fn a_root_cleanup_given_twice_runs_once_and_another_still_joins_it() {
        let scm = crate::engine::Scm::new(crate::testing::TestProcesses::shared(), mixdog_rt::testing::tokens().maintenance_io, std::env::temp_dir());
        let same: Arc<dyn crate::worktree::removal::RootCleanup> = Arc::new(Named("same"));
        let other: Arc<dyn crate::worktree::removal::RootCleanup> = Arc::new(Named("other"));
        let worktrees = Worktrees::new(scm, std::env::temp_dir()).with_root_cleanup(same.clone()).with_root_cleanup(same.clone()).with_root_cleanup(other);
        let names: Vec<&str> = worktrees.cleanups().iter().map(|cleanup| cleanup.name()).collect();
        assert_eq!(names, ["same", "other"]);
    }
}

/// The runtime token of this process's worker snapshots (`worker-snapshots.mjs state()`: a random
/// `worker-snapshots-<uuid>` per process).
fn process_runtime_token() -> &'static str {
    static TOKEN: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TOKEN.get_or_init(|| {
        use sha2::Digest;
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let digest = sha2::Sha256::digest(format!("{}:{nanos}:{:p}", std::process::id(), &TOKEN).as_bytes());
        format!("worker-snapshots-{}", digest.iter().take(8).map(|b| format!("{b:02x}")).collect::<String>())
    })
}

impl Worktrees {
    pub fn new(scm: Arc<Scm>, data_dir: PathBuf) -> Self {
        Self {
            registry: Arc::new(Registry::new(&data_dir)),
            ledger: SnapshotLedger::new(),
            settings: None,
            activity: None,
            cleanups: Vec::new(),
            sizes: Arc::default(),
            freed: Arc::default(),
            folder_users: std::sync::Mutex::new(None),
            looked: Default::default(),
            #[cfg(test)]
            looks: Default::default(),
            #[cfg(test)]
            searches: Default::default(),
            scm,
            data_dir,
        }
    }

    pub(crate) fn looked(&self) -> &crate::worktree::looked::Looked {
        &self.looked
    }

    pub(crate) fn sizes(&self) -> &Arc<crate::worktree::disk::SizeCache> {
        &self.sizes
    }

    /// The bytes every deletion of this process freed so far.
    pub fn freed_bytes(&self) -> u64 {
        self.freed.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(crate) fn freed(&self) -> &std::sync::atomic::AtomicU64 {
        &self.freed
    }

    /// Who is asked for a checkout's folder before a cleanup takes it.
    pub fn set_folder_users(&self, users: Arc<dyn crate::worktree::idle::FolderUsers>) {
        *self.folder_users.lock().expect("folder users") = Some(users);
    }

    pub(crate) fn folder_users(&self) -> Option<Arc<dyn crate::worktree::idle::FolderUsers>> {
        self.folder_users.lock().expect("folder users").clone()
    }

    /// Every id in use, lowercase, those of retired worktrees included: their folder and branch come back under it.
    async fn taken_ids(&self, cancel: &CancellationToken) -> Result<HashSet<String>, ScmFailure> {
        self.with_registry(cancel, |r| {
            let retired = r.retired()?.into_iter().map(|entry| entry.record.id.to_lowercase());
            Ok(r.read()?.into_keys().map(|id| id.to_lowercase()).chain(retired).collect())
        })
        .await
    }

    /// A host cleanup that runs when a folder is removed (desktop terminals, caches keyed by it).
    pub fn with_root_cleanup(mut self, cleanup: Arc<dyn crate::worktree::removal::RootCleanup>) -> Self {
        if !self.cleanups.iter().any(|known| Arc::ptr_eq(known, &cleanup)) {
            self.cleanups.push(cleanup);
        }
        self
    }

    pub(crate) fn cleanups(&self) -> &[Arc<dyn crate::worktree::removal::RootCleanup>] {
        &self.cleanups
    }

    /// The workspace admission a snapshot's folder is held against before its removal.
    pub fn with_activity(mut self, activity: Arc<crate::worktree::activity::Activity>) -> Self {
        self.activity = Some(activity);
        self
    }

    pub(crate) fn activity(&self) -> Option<&Arc<crate::worktree::activity::Activity>> {
        self.activity.as_ref()
    }

    /// Reads the worktree settings (branch prefix, size threshold) from `source` at use time;
    /// without one the defaults apply.
    pub fn with_settings(mut self, source: Arc<dyn SettingsSource>) -> Self {
        self.settings = Some(source);
        self
    }

    pub(crate) async fn current_settings(&self) -> WorktreeSettings {
        match &self.settings {
            Some(source) => source.worktree_settings().await,
            None => WorktreeSettings::default(),
        }
    }

    pub fn ledger(&self) -> Arc<SnapshotLedger> {
        self.ledger.clone()
    }

    /// The id of the snapshot `holder` made in transaction `tx`.
    pub async fn snapshot_of(&self, holder: &str, tx: &str, cancel: &CancellationToken) -> Result<Option<String>, ScmFailure> {
        Ok(self.all(cancel).await?.into_iter().find(|r| is_snapshot_of(r, holder, tx)).map(|r| r.id))
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn scm(&self) -> &Arc<Scm> {
        &self.scm
    }

    pub(crate) async fn put_record(&self, cancel: &CancellationToken, record: WorktreeRecord) -> Result<(), ScmFailure> {
        self.put(cancel, record).await
    }

    pub(crate) async fn all_records(&self, cancel: &CancellationToken) -> Result<Vec<WorktreeRecord>, ScmFailure> {
        self.all(cancel).await
    }

    pub fn registry(&self) -> &Arc<Registry> {
        &self.registry
    }

    pub(crate) async fn with_registry<R: Send + 'static>(
        &self,
        cancel: &CancellationToken,
        job: impl FnOnce(&Registry) -> Result<R, ScmFailure> + Send + 'static,
    ) -> Result<R, ScmFailure> {
        let registry = self.registry.clone();
        on_lane(self.scm.lane, cancel, move || job(&registry)).await?
    }

    pub async fn record(&self, cancel: &CancellationToken, id: &str) -> Result<Option<WorktreeRecord>, ScmFailure> {
        let id = id.to_owned();
        self.with_registry(cancel, move |r| r.get(&id)).await
    }

    async fn put(&self, cancel: &CancellationToken, record: WorktreeRecord) -> Result<(), ScmFailure> {
        self.with_registry(cancel, move |r| r.put(record)).await
    }

    async fn all(&self, cancel: &CancellationToken) -> Result<Vec<WorktreeRecord>, ScmFailure> {
        self.with_registry(cancel, |r| Ok(r.read()?.into_values().collect())).await
    }

    /// Opens and canonicalizes the checkout at `project` without spawning git subprocesses,
    /// returning `(project_path, top_level, common_dir, repo)`.
    pub(crate) async fn open_checkout_repo(
        &self,
        project: &Path,
        cancel: &CancellationToken,
    ) -> Result<(PathBuf, PathBuf, PathBuf, crate::engine::Repo), ScmFailure> {
        let project = self.canonical_paths(vec![project.to_path_buf()], cancel).await?.into_iter().next().expect("one path in, one out");
        let project_text = path_text(&project);
        if !project.is_dir() {
            return Err(errors::project_unknown_text(project_text, "missing", "The project folder no longer exists."));
        }
        let repo = match self.scm.open(&project, cancel).await {
            Ok(repo) => repo,
            Err(ScmFailure::NotARepository) => return Err(errors::unsupported_repo_text(project_text, "The project folder is not a git repository.")),
            Err(other) => return Err(other),
        };
        let Ok(top_level) = repo.root().map(Path::to_path_buf) else {
            return Err(errors::unsupported_repo_text(project_text, "Bare repositories cannot host managed worktrees."));
        };
        let [top_level, common_dir]: [PathBuf; 2] =
            self.canonical_paths(vec![top_level, repo.identity.common_dir.clone()], cancel).await?.try_into().expect("two paths in, two out");
        Ok((project, top_level, common_dir, repo))
    }

    /// Repository facts of `project`: `WORKTREE_PROJECT_UNKNOWN` when the folder is gone,
    /// `WORKTREE_UNSUPPORTED_REPO` for a non-repository, a bare one or one without a commit.
    pub async fn inspect_repo(&self, project: &Path, cancel: &CancellationToken) -> Result<RepoFacts, ScmFailure> {
        let (project, top_level, common_dir, _repo) = self.open_checkout_repo(project, cancel).await?;
        let Some((head, _head_tree)) = self.scm.head_commit_and_tree(cancel, &top_level).await? else {
            return Err(errors::unsupported_repo_text(path_text(&project), "The repository has no commits yet; commit once first."));
        };
        let current_branch = self.scm.checked_out_branch(cancel, &top_level).await?;
        Ok(RepoFacts { project_path: project, current_branch, top_level, common_dir, head })
    }

    /// Node's `canonicalPath` for each path (git reports `C:/…`, short names and links; callers
    /// compare and key by these).
    pub async fn canonical_paths(&self, paths: Vec<PathBuf>, cancel: &CancellationToken) -> Result<Vec<PathBuf>, ScmFailure> {
        on_lane(self.scm.lane, cancel, move || paths.iter().map(|p| canonical_path(p)).collect()).await
    }

    pub async fn list_git_worktrees(&self, cwd: &Path, cancel: &CancellationToken) -> Result<Vec<GitWorktree>, ScmFailure> {
        let text = self.scm.git.read(cancel, cwd, &["worktree", "list", "--porcelain", "-z"]).await?;
        let mut rows = parse_worktree_list(&text);
        let real = self.canonical_paths(rows.iter().map(|r| PathBuf::from(&r.path)).collect(), cancel).await?;
        for (row, path) in rows.iter_mut().zip(real) {
            row.path = path_text(&path);
        }
        Ok(rows)
    }

    async fn local_branches(&self, cwd: &Path, cancel: &CancellationToken) -> Result<HashSet<String>, ScmFailure> {
        let text = self.scm.git.read(cancel, cwd, &["for-each-ref", "--format=%(refname:short)", "refs/heads"]).await?;
        Ok(text.lines().map(|l| l.trim().to_lowercase()).filter(|l| !l.is_empty()).collect())
    }

    /// A managed worktree on a (new or existing) branch, retained by `session_id`. Creation is
    /// recorded `creating` before git runs and `ready` after, so a failure leaves nothing a
    /// removal cannot roll back.
    pub async fn create(&self, request: CreateRequest, cancel: &CancellationToken) -> Result<WorktreeRecord, ScmFailure> {
        Ok(self.create_full(request, cancel).await?.record)
    }

    /// [`Worktrees::create`] with what creation did: the include summary the first turn tells
    /// the agent, and the fate of the project folder's uncommitted changes.
    pub async fn create_full(&self, request: CreateRequest, cancel: &CancellationToken) -> Result<Created, ScmFailure> {
        let facts = self.inspect_repo(&request.project_path, cancel).await?;
        let repo = self.scm.open(&facts.top_level, cancel).await?;
        let _lock = repo.lock_repository().await?;
        if let Some(settled) = self.settle_session_attempts(&request, &facts.common_dir, cancel).await? {
            return Ok(settled);
        }
        validate_create_request(&request)?;
        let subdir = project_subdir(&facts);
        // The project folder's uncommitted changes: a carry is judged by the same status read
        // that counts them; `ask` refuses while there are any.
        let pending = match request.carry.as_deref() {
            Some("carry") => self.assert_carryable(&facts.top_level, &subdir, cancel).await?,
            Some(_) => self.uncommitted_changes(&facts.top_level, &subdir, cancel).await?,
            None => Vec::new(),
        };
        if !pending.is_empty() && request.carry.as_deref() == Some("ask") {
            return Err(errors::dirty_choice(pending));
        }
        let base_commit = self.resolve_start_point(&request, &facts, cancel).await?;
        let settings = self.current_settings().await;
        let root = names::managed_root(&self.data_dir, &facts.common_dir);
        // The main checkout's local env files come along on their own; `.worktreeinclude`
        // applies on top. The estimate must fit before anything is made.
        let entries = self.read_include_entries(&facts.top_level, cancel).await?;
        let env_files = self.untracked_env_files(&facts.top_level, cancel).await?;
        let plan = self.plan_includes(&facts.top_level, &entries, env_files, cancel).await?;
        let (tracked, _needed) =
            self.assert_checkout_fits(&facts.top_level, &base_commit, plan.copy_bytes, &root, settings.size_warn_bytes, request.confirm_large, cancel).await?;
        let mut branches = self.local_branches(&facts.top_level, cancel).await?;
        let prefix = settings.branch_prefix.clone();
        // Reserve a name, then add the checkout; when another process took the branch or the folder
        // between the two, git refuses before making anything and the next free name is reserved
        // once (`manager.mjs:1771-1790`). A branch asked for by name is not retried (:1772).
        let mut attempt = 0;
        let (mut record, path) = loop {
            attempt += 1;
            // `x` is also taken while a branch `x/...` exists (the ref would be a directory).
            let taken = |name: &str| {
                let key = format!("{prefix}{name}").to_lowercase();
                branches.contains(&key) || branches.iter().any(|b| b.starts_with(&format!("{key}/")))
            };
            let ids = self.taken_ids(cancel).await?;
            let slug = names::unique_slug(&names::slug_from_hint(&request.name_hint), |candidate| {
                ids.contains(&candidate.to_lowercase()) || taken(candidate) || root.join(candidate).exists()
            });
            let branch = request.branch.clone().unwrap_or_else(|| format!("{prefix}{slug}"));
            if !self.scm.git.succeeds(cancel, &facts.top_level, &["check-ref-format", "--branch", &branch]).await? {
                return Err(ScmFailure::coded(
                    errors::WORKTREE_UNSUPPORTED_REPO,
                    mixdog_protocol::DomainErrorDetail::WorktreeUnsupportedRepo {
                        project_path: Some(path_text(&facts.project_path)),
                        file: None,
                        line: None,
                        rel: None,
                        base_branch: None,
                        branch: Some(branch),
                    },
                ));
            }
            if request.branch.is_some() && !request.existing_branch && branches.contains(&branch.to_lowercase()) {
                return Err(errors::branch_occupied(branch, None, None, None));
            }
            let path = names::managed_path(&self.data_dir, &facts.common_dir, &slug);
            // A new checkout at this path: no size measured for an earlier one counts.
            self.sizes.forget(&path);
            let warnings = tracked_warnings(&tracked).into_iter().chain(plan.warnings.clone()).collect();
            let mut record = creating_record(&request, &facts, &slug, &branch, &path, &base_commit, warnings);
            self.put(cancel, record.clone()).await?;
            let target = path_text(&path);
            let parent = root.clone();
            on_lane(self.scm.lane, cancel, move || std::fs::create_dir_all(parent)).await??;
            // The ledger is persisted `pending` before git makes the checkout, so a crash leaves a record
            // whose rollback knows to look for it.
            if let Err(failure) = self.set_resource(&mut record, "worktree", "pending", cancel).await {
                self.undo_failed_creation(&mut record, &failure, cancel).await;
                return Err(failure);
            }
            let args: Vec<&str> =
                if request.existing_branch { vec!["worktree", "add", &target, &branch] } else { vec!["worktree", "add", "-b", &branch, &target, &base_commit] };
            match self.scm.git.run(cancel, &facts.top_level, &args).await {
                Ok(_) => break (record, path),
                Err(failure) => {
                    let text = failure.to_string().to_lowercase();
                    if attempt == 1 && request.branch.is_none() && (text.contains("already exists") || text.contains("exists; cannot create")) {
                        branches.insert(branch.to_lowercase());
                        let id = record.id.clone();
                        if let Err(error) = self.with_registry(cancel, move |r| r.delete(&id)).await {
                            self.undo_failed_creation(&mut record, &error, cancel).await;
                            return Err(error);
                        }
                        continue;
                    }
                    // `failCreation`: the same rollback as any later failure (the checkout may be half
                    // made, and `-b` may have made the branch); the git failure is the one surfaced.
                    self.undo_failed_creation(&mut record, &failure, cancel).await;
                    return Err(failure);
                }
            }
        };
        let populated = self.populate_checkout(&mut record, &request, &facts, &plan, &pending, &path, &base_commit, cancel).await;
        match populated {
            Ok((prepared, changes, _carried)) => {
                repo.touched();
                Ok(Created { record, prepared, changes })
            }
            Err((failure, carried)) => {
                // Carried already: the changes go back to the project folder before the
                // worktree that holds them is rolled back (the recovery ref keeps them either way).
                if let Some(reference) = carried
                    && let Err(error) = self.restore_from_recovery_ref(&facts.top_level, &subdir, &reference, cancel).await
                {
                    // Node keeps this as `carryRestore` on the failure, which nothing reads.
                    tracing::warn!(id = %record.id, reference = %reference, "the carried changes were not put back: {error}");
                }
                self.undo_failed_creation(&mut record, &failure, cancel).await;
                Err(failure)
            }
        }
    }

    pub(crate) async fn read_include_entries(&self, top_level: &Path, cancel: &CancellationToken) -> Result<Vec<include::IncludeEntry>, ScmFailure> {
        let file = top_level.join(include::INCLUDE_FILE);
        let text = on_lane(self.scm.lane, cancel, move || match std::fs::read_to_string(file) {
            Ok(text) => Ok(text),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(error) => Err(ScmFailure::from(error)),
        })
        .await??;
        include::parse_include_entries(&text)
    }

    /// `resolveStartPoint`: the base branch's commit (it must exist), then an explicit start commit resolved to a commit.
    async fn resolve_start_point(&self, request: &CreateRequest, facts: &RepoFacts, cancel: &CancellationToken) -> Result<String, ScmFailure> {
        let mut base_commit = facts.head.clone();
        if let Some(branch) = &request.base_branch {
            base_commit = self
                .scm
                .git
                .read(cancel, &facts.top_level, &["rev-parse", "--verify", &format!("refs/heads/{branch}^{{commit}}")])
                .await
                .map_err(|_| errors::base_branch_missing(branch.clone()))?
                .trim()
                .to_owned();
        }
        if let Some(commit) = &request.start_commit {
            let name = mixdog_js::js_trim(commit);
            if name.is_empty() || name.starts_with('-') {
                return Err(ScmFailure::git("A commit is required."));
            }
            let resolved = self
                .scm
                .git
                .outcome(cancel, &facts.top_level, &["rev-parse", "--verify", "--quiet", &format!("{name}^{{commit}}")], &RunOptions::default())
                .await?;
            if !resolved.success() {
                return Err(ScmFailure::git(format!("Commit {name} does not exist.")));
            }
            base_commit = resolved.stdout_text().lines().next().unwrap_or("").trim().to_owned();
        }
        Ok(base_commit)
    }

    /// An earlier attempt's ready worktree, its owner lease written again.
    async fn settled(&self, record: WorktreeRecord, request: &CreateRequest, cancel: &CancellationToken) -> Result<Created, ScmFailure> {
        if !request.runtime_token.trim().is_empty() {
            self.write_owner_lease(&record, &request_owner(request), cancel).await?;
        }
        let prepared = record.extra.get("setup").and_then(|s| s.get("prepared")).cloned().unwrap_or(Value::Null);
        Ok(Created { record, prepared, changes: None })
    }

    /// `settleSessionAttempts` (manager.mjs:1387-1425), before a creation under the repository lock: the
    /// worktree this transaction or the session already has ready, else `None` once every unfinished
    /// earlier attempt of the session in this repository is completed. A transaction another session
    /// made, a ready worktree of another repository, or an attempt still being cleaned up refuses.
    /// A creation of an exact branch (`multiple`) only settles its own transaction.
    async fn settle_session_attempts(&self, request: &CreateRequest, common_dir: &Path, cancel: &CancellationToken) -> Result<Option<Created>, ScmFailure> {
        let tx = request.tx_id.as_str();
        let session = request.session_id.as_str();
        let tx_of = |record: &WorktreeRecord| record.extra.get("txId").and_then(Value::as_str).map(str::to_owned);
        let all = self.all(cancel).await?;
        if let Some(prior) = all.iter().find(|r| tx_of(r).as_deref() == Some(tx))
            && prior.state == "ready"
        {
            if prior.owner_session_id.as_deref() != Some(session) {
                return Err(errors::transaction_of_another_session(tx.to_owned()));
            }
            return self.settled(prior.clone(), request, cancel).await.map(Some);
        }
        let multiple = request.branch.is_some();
        for mut record in all.into_iter().filter(|r| r.owner_session_id.as_deref() == Some(session)) {
            if multiple && tx_of(&record).as_deref() != Some(tx) {
                continue;
            }
            let same_repo = path_key(Path::new(&record.repo_common_dir)) == path_key(common_dir);
            if record.state == "ready" {
                if !same_repo {
                    return Err(errors::session_attempt_conflict("This session already retains a worktree of another repository.", record.id, None));
                }
                return self.settled(record, request, cancel).await.map(Some);
            }
            if !same_repo {
                continue;
            }
            // An earlier attempt of this session never finished (or its removal was interrupted): complete that first.
            let (removed, remaining) = if record.state == "deleting" {
                // An interrupted automatic removal whose checkout is still there leaves this session its worktree.
                let settled = if Self::is_automatic(&record) { self.settle_automatic(&mut record, cancel).await? } else { None };
                if record.state == "ready" {
                    return self.settled(record, request, cancel).await.map(Some);
                }
                let deletion = match settled {
                    Some(deletion) => deletion,
                    None => self.finish_deletion(&mut record, cancel).await?,
                };
                (deletion.removed, deletion.remaining)
            } else {
                self.rollback_record(&mut record, None, cancel).await?
            };
            if !removed {
                return Err(errors::session_attempt_conflict(
                    "A previous worktree of this session is still being cleaned up; try again.",
                    record.id,
                    Some(remaining),
                ));
            }
        }
        Ok(None)
    }

    /// `setResource`: one resource of the creation ledger, persisted.
    async fn set_resource(&self, record: &mut WorktreeRecord, key: &str, state: &str, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let mut resources = record.extra.get("resources").cloned().filter(Value::is_object).unwrap_or_else(|| json!({}));
        resources[key] = json!(state);
        record.extra.insert("resources".into(), resources);
        self.put(cancel, record.clone()).await
    }

    async fn undo_failed_creation(&self, record: &mut WorktreeRecord, failure: &ScmFailure, cancel: &CancellationToken) {
        match self.rollback_record(record, Some(&failure.to_string()), cancel).await {
            Ok((true, _)) => {}
            Ok((false, remaining)) => tracing::warn!(id = %record.id, remaining = %json!(remaining), "a failed creation was not fully rolled back"),
            Err(error) => tracing::warn!(id = %record.id, "a failed creation was not rolled back: {error}"),
        }
    }

    /// Locks the fresh checkout, binds its owner lease, moves or leaves the project folder's
    /// changes and applies the includes. On failure the carried recovery ref (if any) comes
    /// back with the error so the caller can put the changes back.
    #[allow(clippy::too_many_arguments)]
    async fn populate_checkout(
        &self,
        record: &mut WorktreeRecord,
        request: &CreateRequest,
        facts: &RepoFacts,
        plan: &include::IncludePlan,
        pending: &[String],
        path: &Path,
        base_commit: &str,
        cancel: &CancellationToken,
    ) -> Result<(Value, Option<Value>, Option<String>), (ScmFailure, Option<String>)> {
        let plain = |failure: ScmFailure| (failure, None);
        let subdir = project_subdir(facts);
        self.lock_checkout_for_session(record, request, facts, path, cancel).await.map_err(plain)?;
        // Carried before the include entries are copied, so an include never stands in the way
        // of a carried file; the status is read again inside, right before acting.
        let mut changes = (!pending.is_empty()).then(|| json!({ "mode": "left", "count": pending.len() }));
        let mut carried: Option<String> = None;
        if request.carry.as_deref() == Some("carry") {
            let label = record.id.clone();
            let (count, reference) = self.carry_uncommitted_changes(&facts.top_level, &subdir, path, base_commit, &label, cancel).await.map_err(plain)?;
            carried = reference.clone();
            // The recovery ref stays until the caller has committed the move or put the changes back.
            changes = (count > 0).then(|| json!({ "mode": "carried", "count": count, "recoveryRef": reference }));
        }
        // The include copies and links: the ledger is written `pending` before each resource is
        // made and `created` after, so a rollback knows what this transaction produced.
        let applied = if plan.items.is_empty() {
            Vec::new()
        } else {
            self.apply_includes_recorded(record, plan, path, cancel).await.map_err(|failure| (failure, carried.clone()))?
        };
        let mut warnings: Vec<String> = record.extra.get("warnings").and_then(|w| serde_json::from_value(w.clone()).ok()).unwrap_or_default();
        warnings.extend(applied.iter().cloned());
        record.extra.insert("warnings".into(), json!(warnings));
        let made: Vec<include::IncludeItem> = include::ledger_of(record).into_iter().filter(|i| i.status == "created").collect();
        let rels = |mode: &str| made.iter().filter(|i| i.mode == mode).map(|i| i.rel.clone()).collect::<Vec<_>>();
        let prepared = json!({
            "root": path_text(&facts.top_level),
            "copied": rels("copy"),
            "linked": rels("link"),
            "skipped": plan.warnings.iter().chain(applied.iter()).collect::<Vec<_>>(),
        });
        // Whichever path made it, the first turn a session runs here installs its dependencies
        // in the worktree folder (the setup claim).
        record.extra.insert("setup".into(), json!({ "pending": true, "prepared": prepared }));
        record.state = "ready".into();
        self.put(cancel, record.clone()).await.map_err(|failure| (failure, carried.clone()))?;
        Ok((prepared, changes, carried))
    }

    /// Locks the fresh checkout against pruning and, when the request carries a runtime, binds the owner lease.
    async fn lock_checkout_for_session(
        &self,
        record: &mut WorktreeRecord,
        request: &CreateRequest,
        facts: &RepoFacts,
        path: &Path,
        cancel: &CancellationToken,
    ) -> Result<(), ScmFailure> {
        let target = path_text(path);
        let reason = format!("mixdog session={}", request.session_id);
        self.set_resource(record, "worktree", "created", cancel).await?;
        self.set_resource(record, "lock", "pending", cancel).await?;
        self.scm.git.run(cancel, &facts.project_path, &["worktree", "lock", "--reason", &reason, &target]).await?;
        self.set_resource(record, "lock", "created", cancel).await?;
        if !request.runtime_token.trim().is_empty() {
            self.set_resource(record, "owner", "pending", cancel).await?;
            self.write_owner_lease(record, &request_owner(request), cancel).await?;
            self.set_resource(record, "owner", "created", cancel).await?;
        }
        Ok(())
    }

    /// A read-only detached checkout of `commit`, held by `holder` and removed with its turn. The
    /// holder's runtime is this process's worker-snapshot runtime (`worker-snapshots.mjs state()`).
    pub async fn snapshot(
        &self,
        project: &Path,
        holder: &str,
        commit: &str,
        tx_id: &str,
        confirm_large: bool,
        cancel: &CancellationToken,
    ) -> Result<WorktreeRecord, ScmFailure> {
        let owner = Owner { session_id: holder.to_owned(), runtime_token: process_runtime_token().to_owned(), pid: Some(std::process::id()) };
        self.snapshot_held(project, &owner, commit, tx_id, confirm_large, cancel).await
    }

    /// [`Self::snapshot`] for a holder with its own runtime (`createSnapshotWorktree`,
    /// `manager.mjs:1846-1940`): the checkout is locked with `mixdog snapshot session=<holder>` and
    /// the holder's owner lease is written, the record carrying the resources ledger a rollback
    /// reads (`worktree`, `lock`, `owner`: `pending` before each is made, `created` after).
    pub async fn snapshot_held(
        &self,
        project: &Path,
        holder: &Owner,
        commit: &str,
        tx_id: &str,
        confirm_large: bool,
        cancel: &CancellationToken,
    ) -> Result<WorktreeRecord, ScmFailure> {
        holder.validate()?;
        let holder_id = holder.session_id.as_str();
        let facts = self.inspect_repo(project, cancel).await?;
        let repo = self.scm.open(&facts.top_level, cancel).await?;
        let _lock = repo.lock_repository().await?;
        let common = path_text(&facts.common_dir);
        if let Some(found) = self.all(cancel).await?.into_iter().find(|r| r.repo_common_dir == common && is_snapshot_of(r, holder_id, tx_id)) {
            return Ok(found);
        }
        let ids = self.taken_ids(cancel).await?;
        let root = names::managed_root(&self.data_dir, &facts.common_dir);
        // The same size preflight as a branch worktree, before anything is made.
        let settings = self.current_settings().await;
        self.assert_checkout_fits(&facts.top_level, commit, 0, &root, settings.size_warn_bytes, confirm_large, cancel).await?;
        let slug = names::unique_slug("snapshot", |c| ids.contains(&c.to_lowercase()) || root.join(c).exists());
        let path = names::managed_path(&self.data_dir, &facts.common_dir, &slug);
        let mut record = snapshot_record(&facts, &slug, &path, commit, holder_id, tx_id);
        self.put(cancel, record.clone()).await?;
        let parent = root.clone();
        on_lane(self.scm.lane, cancel, move || std::fs::create_dir_all(parent)).await??;
        if let Err(failure) = self.add_snapshot_checkout(&mut record, &facts, holder, commit, &path, cancel).await {
            // `rollbackCreation` over the ledger as far as it got; the creation's failure is the one surfaced.
            self.undo_failed_creation(&mut record, &failure, cancel).await;
            return Err(failure);
        }
        self.ledger.register(&record.id, &path);
        Ok(record)
    }

    async fn add_snapshot_checkout(
        &self,
        record: &mut WorktreeRecord,
        facts: &RepoFacts,
        holder: &Owner,
        commit: &str,
        path: &Path,
        cancel: &CancellationToken,
    ) -> Result<(), ScmFailure> {
        let target = path_text(path);
        self.set_resource(record, "worktree", "pending", cancel).await?;
        self.scm.git.run(cancel, &facts.top_level, &["worktree", "add", "--detach", &target, commit]).await?;
        self.set_resource(record, "worktree", "created", cancel).await?;
        self.set_resource(record, "lock", "pending", cancel).await?;
        let reason = format!("mixdog snapshot session={}", holder.session_id);
        self.scm.git.run(cancel, &facts.project_path, &["worktree", "lock", "--reason", &reason, &target]).await?;
        self.set_resource(record, "lock", "created", cancel).await?;
        self.set_resource(record, "owner", "pending", cancel).await?;
        self.write_owner_lease(record, holder, cancel).await?;
        self.set_resource(record, "owner", "created", cancel).await?;
        record.state = "ready".into();
        self.put(cancel, record.clone()).await
    }

    /// Managed worktrees (optionally of one repository) with who keeps them.
    pub async fn list(&self, repo_common_dir: Option<&Path>, retention: &dyn Retention, cancel: &CancellationToken) -> Result<Vec<Value>, ScmFailure> {
        let scope = repo_common_dir.map(path_key);
        let mut rows = Vec::new();
        for record in self.all(cancel).await? {
            if scope.as_ref().is_some_and(|s| *s != path_key(Path::new(&record.repo_common_dir))) {
                continue;
            }
            let live = retention.owner_live(&record);
            let removable = record.state == "ready" && !live && (!retention.retained(&record) || record.extra.get("disposable") == Some(&Value::Bool(true)));
            let mut row = entry_json(&record);
            row["ownerLive"] = json!(live);
            row["removable"] = json!(removable);
            rows.push(row);
        }
        Ok(rows)
    }

    pub(crate) fn assert_not_shared(record: &WorktreeRecord, session: Option<&str>) -> Result<(), ScmFailure> {
        let mut others: Vec<String> = record.shared_session_ids.clone();
        others.extend(record.owner_session_id.clone());
        others.retain(|id| Some(id.as_str()) != session);
        others.sort();
        others.dedup();
        if others.is_empty() { Ok(()) } else { Err(errors::shared_by_others(others)) }
    }

    /// `WORKTREE_DIRTY` / `WORKTREE_UNMERGED` that a ready worktree's removal would refuse.
    pub(crate) async fn assert_removable(&self, record: &WorktreeRecord, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let path = PathBuf::from(&record.path);
        // A merge, rebase, pick, revert or bisect may hold work that neither the files nor HEAD
        // show yet.
        if path.exists()
            && let Ok(identity) = self.scm.open(&path, cancel).await
            && operation_in_progress(&identity.identity.git_dir).is_some()
        {
            return Err(errors::dirty(Some(record.id.clone()), None, None, None));
        }
        let dirty = self.dirty_paths(record, cancel).await?;
        if !dirty.is_empty() {
            return Err(errors::dirty_files(record.id.clone(), dirty));
        }
        // An include item this checkout has the last one of: replaced here, or changed or gone in the project.
        let items = self.include_roots(record);
        if !items.is_empty() {
            let mut last = self.automatic_keep_paths(record, false, cancel).await?.work();
            last.retain(|path| items.iter().any(|item| crate::worktree::measure::covered_by(item, path)));
            if !last.is_empty() {
                return Err(errors::dirty_files(record.id.clone(), last));
            }
        }
        let unmerged = self.checkout_unmerged(record, cancel).await?.1.len() as u64;
        if unmerged > 0 {
            return Err(errors::unmerged_commits(record.id.clone(), record.branch.clone(), record.merge_target.clone(), unmerged));
        }
        Ok(())
    }

    /// `assertManagedCheckoutPath` (manager.mjs): `WORKTREE_PATH_UNSAFE` unless the record's path is exactly the managed path of its id,
    /// inside the managed root, and (when present) its `.git` file links back into this repository's worktree admin dir; all compared
    /// canonical, so a data dir spelled through a link or junction is the same store. A checkout whose `.git` is already gone
    /// passes only while empty or after a recorded attempt (a removal tried, a rollback begun); a folder that is gone passes.
    pub(crate) async fn assert_managed_path(&self, record: &WorktreeRecord, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let unsafe_ = |reason: &str| errors::path_unsafe(record.id.clone(), record.path.clone(), Some(reason));
        if names::name_error(&record.id).is_some() {
            return Err(unsafe_("invalid-id"));
        }
        let common = Path::new(&record.repo_common_dir);
        let path = Path::new(&record.path);
        let [real_path, real_root, real_expected]: [PathBuf; 3] = self
            .canonical_paths(
                vec![path.to_path_buf(), names::managed_root(&self.data_dir, common), names::managed_path(&self.data_dir, common, &record.id)],
                cancel,
            )
            .await?
            .try_into()
            .expect("three paths in, three out");
        let (key, root) = (path_key(&real_path), path_key(&real_root));
        if key != path_key(&real_expected) || key == root || !key.starts_with(&format!("{root}/")) {
            return Err(unsafe_("outside-managed-root"));
        }
        if crate::worktree::housekeeping::is_gone(path) {
            return Ok(());
        }
        self.assert_back_link(record, cancel).await
    }

    /// The checkout's `.git` file links back into this repository's worktree admin dir.
    async fn assert_back_link(&self, record: &WorktreeRecord, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let unsafe_ = |reason: &str| errors::path_unsafe(record.id.clone(), record.path.clone(), Some(reason));
        let common = Path::new(&record.repo_common_dir);
        let path = Path::new(&record.path);
        let dot_git = path.join(".git");
        let info = match dot_git.symlink_metadata() {
            Ok(info) => info,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let truthy = |value: Option<&Value>| value.is_some_and(|v| !v.is_null() && v != &json!(false) && v != &json!(0) && v != &json!(""));
                let attempted = truthy(record.extra.get("deleting").and_then(|deleting| deleting.get("lastAttemptAt")))
                    || truthy(record.extra.get("recovery").and_then(|recovery| recovery.get("remaining")))
                    || record.state == "recovery";
                let empty = std::fs::read_dir(path).map_err(|_| unsafe_("no-back-link"))?.next().is_none();
                return if attempted || empty { Ok(()) } else { Err(unsafe_("no-back-link")) };
            }
            Err(_) => return Err(unsafe_("unreadable")),
        };
        if !info.is_file() {
            return Err(unsafe_("not-a-linked-checkout"));
        }
        let text = std::fs::read_to_string(&dot_git).map_err(|_| unsafe_("unreadable"))?;
        let gitdir = text.lines().find_map(|line| line.strip_prefix("gitdir:")).map(str::trim).filter(|gitdir| !gitdir.is_empty());
        let admin = common.join("worktrees");
        let linked = match gitdir {
            Some(gitdir) => {
                let [real_gitdir, real_admin]: [PathBuf; 2] =
                    self.canonical_paths(vec![PathBuf::from(gitdir), admin], cancel).await?.try_into().expect("two paths in, two out");
                let (gitdir_key, admin_key) = (path_key(&real_gitdir), path_key(&real_admin));
                gitdir_key != admin_key && gitdir_key.starts_with(&format!("{admin_key}/"))
            }
            None => false,
        };
        if linked { Ok(()) } else { Err(unsafe_("foreign-back-link")) }
    }

    /// `assertWorktreeRemovable`: the refusal a removal would raise, checked before anything
    /// moves. An unknown entry is `WORKTREE_MISSING`; another session's reference and retained
    /// recovery records refuse whatever `force` is; only a ready entry has a checkout to check,
    /// and dirty or unmerged work in it needs `force`. `session_id` is the session asking (the
    /// owner when none).
    pub async fn assert_worktree_removable(&self, entry_id: &str, force: bool, session_id: Option<&str>, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let mut record = self.record(cancel, entry_id).await?.ok_or_else(|| errors::missing(Some(entry_id.to_owned()), None, None))?;
        record.branch = self.checked_out_branch_of(&record, cancel).await?;
        Self::assert_not_shared(&record, session_id.or(record.owner_session_id.as_deref()))?;
        self.assert_recovery_stores_clear(&record, cancel).await?;
        if record.state != "ready" {
            return Ok(());
        }
        self.assert_managed_path(&record, cancel).await?;
        if force {
            return Ok(());
        }
        self.assert_removable(&record, cancel).await
    }

    /// Removes a managed worktree. Dirty or unmerged work needs `force`; the branch goes with it
    /// once git considers it merged.
    pub async fn remove(&self, entry_id: &str, force: bool, session_id: Option<&str>, cancel: &CancellationToken) -> Result<Value, ScmFailure> {
        let request =
            crate::worktree::removal::RemoveRequest { entry_id: entry_id.to_owned(), force, session_id: session_id.map(str::to_owned), ..Default::default() };
        self.remove_managed(request, cancel).await
    }

    /// Removes the managed worktree at `path` (`git worktree remove <path>`).
    pub async fn remove_by_path(&self, path: &Path, force: bool, session_id: Option<&str>, cancel: &CancellationToken) -> Result<Value, ScmFailure> {
        let wanted = path_key(path);
        let record = self
            .all(cancel)
            .await?
            .into_iter()
            .find(|r| path_key(Path::new(&r.path)) == wanted)
            .ok_or_else(|| errors::path_unsafe(String::new(), path_text(path), Some("not-managed")))?;
        if is_snapshot(&record) {
            return self.remove_snapshot_for(&record.id, force, session_id, cancel).await;
        }
        self.remove(&record.id, force, session_id, cancel).await
    }

    /// Removes what no session keeps: clean, merged, unretained worktrees of the repository
    /// (every repository with `None`). `dry_run` only names them.
    pub async fn prune(
        &self,
        repo_common_dir: Option<&Path>,
        retention: &dyn Retention,
        dry_run: bool,
        cancel: &CancellationToken,
    ) -> Result<Value, ScmFailure> {
        let rows = self.list(repo_common_dir, retention, cancel).await?;
        let removable: Vec<Value> = rows.into_iter().filter(|row| row["removable"] == true).collect();
        if dry_run {
            return Ok(json!({ "dryRun": true, "wouldRemove": removable }));
        }
        let (mut removed, mut kept) = (Vec::new(), Vec::new());
        for row in removable {
            let id = row["id"].as_str().unwrap_or_default().to_owned();
            match self.remove(&id, false, row["ownerSessionId"].as_str(), cancel).await {
                Ok(_) => removed.push(json!(id)),
                Err(ScmFailure::Cancelled) => return Err(ScmFailure::Cancelled),
                Err(failure) => kept.push(json!({ "id": id, "code": failure.code() })),
            }
        }
        Ok(json!({ "removed": removed, "kept": kept }))
    }

    /// Merges the worktree's branch into the project folder's branch; the target is remembered
    /// on the record so a later removal checks against it.
    pub async fn merge(&self, entry_id: &str, target: Option<&str>, confirmed: bool, cancel: &CancellationToken) -> Result<MergeResult, ScmFailure> {
        let record = self.record(cancel, entry_id).await?.ok_or_else(|| errors::missing(Some(entry_id.to_owned()), None, None))?;
        let Some(branch) = record.branch.clone() else {
            return Err(errors::missing(Some(entry_id.to_owned()), None, None));
        };
        let project = PathBuf::from(&record.project_path);
        // The lock follows the repository (the common dir when the project folder moved), as Node's `withRepoLock(record.repoCommonDir)`.
        let repo: Repo = self.scm.open(&crate::worktree::housekeeping::repo_cwd(&record), cancel).await?;
        let _lock = repo.lock_repository().await?;
        let source = PathBuf::from(&record.path);
        let operation = self.scm.open(&source, cancel).await.ok().and_then(|r| operation_in_progress(&r.identity.git_dir));
        let dirty = self.scm.uncommitted_paths(cancel, &source).await?;
        if operation.is_some() || !dirty.is_empty() {
            return Err(errors::dirty(Some(record.id.clone()), operation.map(|o| operation_verb(o).to_owned()), Some(dirty.len() as u64), None));
        }
        let merged = self.scm.merge_branch_into_checkout(cancel, &project, &branch, target, confirmed, None).await?;
        if merged.merged {
            let mut current = self.record(cancel, entry_id).await?.unwrap_or(record);
            if current.merge_target.as_deref() != Some(merged.target.as_str()) {
                current.merge_target = Some(merged.target.clone());
                self.put(cancel, current).await?;
            }
        }
        repo.touched();
        Ok(merged)
    }
}
