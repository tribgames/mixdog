//! The project folder's branches: who holds each, the coordinated checkout, the merge of a
//! worktree or any branch into the folder's branch, and the one guarded path of every merge,
//! folder cleanup and branch deletion (`manage_project_branch`).
//!
//! The session layer supplies admission (which sessions and workers use an affected folder)
//! through [`FolderAdmission`]; this module owns the git and ref validation.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::path::Path;
use std::path::PathBuf;

use async_trait::async_trait;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;
use crate::git::RunOptions;
use crate::repo::on_lane;
use crate::worktree::errors;
use crate::worktree::housekeeping::prune_own_registrations;
use crate::worktree::manager::GitWorktree;
use crate::worktree::manager::RepoFacts;
use crate::worktree::manager::Worktrees;
use crate::worktree::manager::entry_json;
use crate::worktree::merge::parse_status_paths;
use crate::worktree::ownership::pid_alive_or_unknown;
use crate::worktree::paths::same_path as same;

/// What admitting the affected folders produced: the sessions that retain them. Dropping it
/// ends the admission.
pub struct Admitted {
    pub retained_session_ids: Vec<String>,
    pub hold: Option<Box<dyn Send>>,
}

/// Admission of a folder-changing action: refuses while a session turn, worker or background
/// shell uses an affected folder (`WORKTREE_BUSY_JOBS`).
#[async_trait]
pub trait FolderAdmission: Send + Sync {
    async fn admit(&self, folders: &[PathBuf], removing: bool) -> Result<Admitted, ScmFailure>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckoutRequest {
    pub project_path: PathBuf,
    pub branch: Option<String>,
    pub create: bool,
    pub remote: bool,
    pub start_point: Option<String>,
    pub detach: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ProjectBranchState {
    pub branch: String,
    pub commit: String,
    pub target: Option<String>,
    pub target_commit: Option<String>,
    pub path: Option<String>,
    pub worktree_id: Option<String>,
    /// `project`, `managed`, `external` or `free`.
    pub kind: &'static str,
}

impl ProjectBranchState {
    pub fn to_json(&self) -> Value {
        json!({
            "branch": self.branch,
            "commit": self.commit,
            "target": self.target,
            "targetCommit": self.target_commit,
            "path": self.path,
            "worktreeId": self.worktree_id,
            "kind": self.kind,
        })
    }
}

#[derive(Clone, Debug)]
pub struct ManageRequest {
    pub project_path: PathBuf,
    pub branch: String,
    /// `merge`, `remove-worktree` or `delete-branch`.
    pub action: String,
    pub commit: String,
    pub target: Option<String>,
    pub target_commit: Option<String>,
    pub confirmed: bool,
    pub force: bool,
}

impl Worktrees {
    pub async fn valid_branch_name(&self, cwd: &Path, branch: &str, cancel: &CancellationToken) -> Result<bool, ScmFailure> {
        if branch.trim().is_empty() || branch.starts_with('-') {
            return Ok(false);
        }
        self.scm().git.succeeds(cancel, cwd, &["check-ref-format", "--branch", branch]).await
    }

    /// Node `branchCommitPair`: the commit ids of two local branches from one `rev-parse` (the
    /// trailing `--` makes a missing one fail the call); `None` whenever the answer is not exactly
    /// two commit ids, and the caller then reads each on its own.
    async fn branch_commit_pair(&self, cwd: &Path, first: &str, second: &str, cancel: &CancellationToken) -> Result<Option<(String, String)>, ScmFailure> {
        let (a, b) = (format!("refs/heads/{first}^{{commit}}"), format!("refs/heads/{second}^{{commit}}"));
        let out = self.scm().git.outcome(cancel, cwd, &["rev-parse", &a, &b, "--"], &RunOptions::default()).await?;
        let text = out.stdout_text();
        let mut lines = text.split('\n').map(str::trim);
        let (first, second, dashes) = (lines.next().unwrap_or(""), lines.next().unwrap_or(""), lines.next().unwrap_or(""));
        let commit = |s: &str| (40..=64).contains(&s.len()) && s.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
        Ok((out.success() && commit(first) && commit(second) && dashes == "--" && lines.all(str::is_empty)).then(|| (first.to_owned(), second.to_owned())))
    }

    async fn local_branch_commits(&self, cwd: &Path, cancel: &CancellationToken) -> Result<Vec<(String, String)>, ScmFailure> {
        let text = self.scm().git.run(cancel, cwd, &["for-each-ref", "--format=%(refname:short)%09%(committerdate:iso-strict)", "refs/heads/"]).await?;
        Ok(text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(|line| match line.split_once('\t') {
                Some((name, at)) => (name.to_owned(), at.to_owned()),
                None => (line.to_owned(), String::new()),
            })
            .collect())
    }

    /// Local branches of the project and who holds each.
    pub async fn branch_occupancy(&self, project: &Path, session_id: Option<&str>, cancel: &CancellationToken) -> Result<Value, ScmFailure> {
        let facts = self.inspect_repo(project, cancel).await?;
        // The branch list, the worktree list and the registry are read together (Node `listBranchOccupancy`).
        let (commits, worktrees, records, retired) = tokio::try_join!(
            self.local_branch_commits(&facts.project_path, cancel),
            self.list_git_worktrees(&facts.project_path, cancel),
            self.all_records(cancel),
            self.with_registry(cancel, |registry| registry.retired()),
        )?;
        let common = facts.common_dir.to_string_lossy().into_owned();
        let managed: Vec<_> = records.into_iter().filter(|r| same(&r.repo_common_dir, &common)).collect();
        let top = facts.top_level.to_string_lossy().into_owned();
        let occupancy: Vec<Value> = commits
            .iter()
            .map(|(branch, _)| {
                // A prunable registration (its folder is gone) holds nothing.
                let Some(holder) = worktrees.iter().find(|w| w.branch.as_deref() == Some(branch) && !w.prunable) else {
                    let archived =
                        retired.iter().find(|entry| entry.saved.is_some() && entry.branch == *branch && same(&entry.record.repo_common_dir, &common));
                    return match archived.map(|entry| &entry.record) {
                        Some(record) => json!({ "branch": branch, "kind": "session", "sessionId": record.owner_session_id, "path": record.path }),
                        None => json!({ "branch": branch, "kind": "free" }),
                    };
                };
                if same(&holder.path, &top) {
                    return json!({ "branch": branch, "kind": "current", "path": holder.path });
                }
                match managed.iter().find(|r| same(&r.path, &holder.path)).and_then(|r| r.owner_session_id.clone()) {
                    Some(owner) => json!({ "branch": branch, "kind": "session", "sessionId": owner, "path": holder.path }),
                    None => json!({ "branch": branch, "kind": "external", "path": holder.path }),
                }
            })
            .collect();
        let committed_at: serde_json::Map<String, Value> =
            commits.iter().filter(|(_, at)| !at.is_empty()).map(|(name, at)| (name.clone(), json!(at))).collect();
        let retained = session_id.and_then(|id| managed.iter().find(|r| r.owner_session_id.as_deref() == Some(id) && r.state == "ready"));
        Ok(json!({
            "branches": commits.iter().map(|(name, _)| name).collect::<Vec<_>>(),
            "occupancy": occupancy,
            "committedAt": committed_at,
            "retainedWorktree": retained.map(entry_json),
        }))
    }

    /// The full id of the commit an object id (4–64 hex) names. Object names only
    /// (`--disambiguate`): a branch or tag spelled like a hex id never shadows the commit.
    async fn commit_by_id(&self, cwd: &Path, value: &str, cancel: &CancellationToken) -> Result<String, ScmFailure> {
        let id = value.trim();
        if id.len() < 4 || id.len() > 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(ScmFailure::invalid("commit", "a commit id"));
        }
        let git = &self.scm().git;
        let listed = git.outcome(cancel, cwd, &["rev-parse", &format!("--disambiguate={id}")], &RunOptions::default()).await?;
        let mut commits: Vec<String> = Vec::new();
        for candidate in listed.stdout_text().split_whitespace() {
            let peeled = git.outcome(cancel, cwd, &["rev-parse", "--verify", "--quiet", &format!("{candidate}^{{commit}}")], &RunOptions::default()).await?;
            let found = peeled.stdout_text().lines().next().unwrap_or("").trim().to_owned();
            if peeled.success() && !commits.contains(&found) {
                commits.push(found);
            }
        }
        match commits.len() {
            1 => Ok(commits.remove(0)),
            0 => Err(ScmFailure::invalid("commit", format!("an existing commit, not {id}"))),
            _ => Err(ScmFailure::invalid("commit", format!("an unambiguous commit, {id} is ambiguous"))),
        }
    }

    /// A git command whose failure reads as Node's `gitFailure` (`git <args> failed (exit N): <diagnostic>`,
    /// code `GIT_FAILED`) rather than git's bare stderr.
    async fn checked_git(&self, cancel: &CancellationToken, cwd: &Path, args: &[&str]) -> Result<String, ScmFailure> {
        let out = self.scm().git.outcome(cancel, cwd, args, &RunOptions::default()).await?;
        if out.success() {
            return Ok(out.stdout_text().to_string());
        }
        let stderr = out.stderr_text().trim().to_owned();
        let stdout = out.stdout_text().trim().to_owned();
        let detail = if !stderr.is_empty() {
            stderr
        } else if !stdout.is_empty() {
            stdout
        } else {
            "no diagnostic".to_owned()
        };
        let code = out.code.map_or("null".to_owned(), |code| code.to_string());
        Err(ScmFailure::refused("GIT_FAILED", format!("git {} failed (exit {code}): {detail}", args.join(" "))))
    }

    /// `WORKTREE_DIRTY` (`project-dirty`) while the project folder has uncommitted tracked
    /// changes. Nothing is carried: `git switch` keeps compatible uncommitted changes, which
    /// would silently move them onto the other commit.
    async fn assert_project_folder_clean(&self, facts: &RepoFacts, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let status = self.scm().git.read(cancel, &facts.top_level, &["status", "--porcelain=v1", "-z", "--untracked-files=no"]).await?;
        let dirty = parse_status_paths(&status);
        if dirty.is_empty() { Ok(()) } else { Err(errors::project_dirty(dirty)) }
    }

    async fn detach_project_folder(&self, project: &Path, commit_id: &str, cancel: &CancellationToken) -> Result<Value, ScmFailure> {
        let facts = self.inspect_repo(project, cancel).await?;
        let repo = self.scm().open(&facts.project_path, cancel).await?;
        let _lock = repo.lock_repository().await?;
        let commit = self.commit_by_id(&facts.project_path, commit_id, cancel).await?;
        let head = self.scm().git.run(cancel, &facts.project_path, &["rev-parse", "HEAD"]).await?.trim().to_owned();
        if head == commit && self.scm().checked_out_branch(cancel, &facts.project_path).await?.is_none() {
            return Ok(json!({ "branch": null, "changed": false, "commit": commit, "detached": true }));
        }
        self.assert_project_folder_clean(&facts, cancel).await?;
        self.checked_git(cancel, &facts.project_path, &["switch", "--detach", &commit]).await?;
        repo.touched();
        Ok(json!({ "branch": null, "changed": true, "commit": commit, "detached": true }))
    }

    async fn find_by_path(&self, path: &str, cancel: &CancellationToken) -> Result<Option<crate::worktree::registry::WorktreeRecord>, ScmFailure> {
        Ok(self.all_records(cancel).await?.into_iter().find(|r| same(&r.path, path)))
    }

    /// Coordinated checkout in the project folder. A branch checked out in any other worktree
    /// is `WORKTREE_BRANCH_OCCUPIED`, a folder with uncommitted tracked changes is
    /// `WORKTREE_DIRTY` (`project-dirty`): nothing is carried to the other branch. `remote`
    /// checks out the local branch of a remote-tracking `origin/x` (created to track it);
    /// `start_point` (with `create`) starts the new branch at that commit; `detach` (alone)
    /// checks that commit out detached.
    pub async fn checkout_project_branch(&self, request: CheckoutRequest, cancel: &CancellationToken) -> Result<Value, ScmFailure> {
        if let Some(detach) = &request.detach {
            if request.branch.is_some() || request.create || request.remote || request.start_point.is_some() {
                return Err(ScmFailure::invalid("detach", "alone, without branch, create, remote or startPoint"));
            }
            return self.detach_project_folder(&request.project_path, detach, cancel).await;
        }
        let requested = request.branch.clone().filter(|b| !b.trim().is_empty()).ok_or_else(|| ScmFailure::invalid("branch", "a branch name"))?;
        if request.create && request.remote {
            return Err(ScmFailure::invalid("create", "exclusive with remote"));
        }
        if request.start_point.as_deref().is_some_and(|s| s.trim().is_empty()) || (request.start_point.is_some() && !request.create) {
            return Err(ScmFailure::invalid("startPoint", "a commit, with create"));
        }
        let facts = self.inspect_repo(&request.project_path, cancel).await?;
        let repo = self.scm().open(&facts.project_path, cancel).await?;
        let _lock = repo.lock_repository().await?;
        let cwd = facts.project_path.clone();
        let git = &self.scm().git;
        let start = match &request.start_point {
            Some(point) => Some(self.commit_by_id(&cwd, point, cancel).await?),
            None => None,
        };
        let (branch, tracking) = if request.remote { self.resolve_remote_branch(&cwd, &requested, cancel).await? } else { (requested, None) };
        if !self.valid_branch_name(&cwd, &branch, cancel).await? {
            return Err(ScmFailure::invalid("branch", format!("a valid branch name, not {branch}")));
        }
        let current = self.scm().checked_out_branch(cancel, &cwd).await?;
        if current.as_deref() == Some(branch.as_str()) && !request.create {
            return Ok(json!({ "branch": branch, "changed": false, "commit": facts.head }));
        }
        self.assert_branch_unoccupied(&facts, &branch, cancel).await?;
        self.assert_project_folder_clean(&facts, cancel).await?;
        let mut args: Vec<&str> = vec!["switch", &branch];
        if request.create {
            args = vec!["switch", "-c", &branch];
            if let Some(start) = &start {
                args.push(start);
            }
        } else if let Some(tracking) = &tracking {
            args = vec!["switch", "-c", &branch, "--track", tracking];
        }
        self.checked_git(cancel, &cwd, &args).await?;
        let head = git.run(cancel, &cwd, &["rev-parse", "HEAD"]).await?.trim().to_owned();
        repo.touched();
        let mut out = json!({ "branch": branch, "changed": true, "commit": head });
        if let Some(tracking) = tracking {
            out["tracking"] = json!(tracking);
        }
        Ok(out)
    }

    /// The local branch a remote-tracking `origin/x` checks out as, and the remote branch to track when no local one exists.
    async fn resolve_remote_branch(&self, cwd: &Path, requested: &str, cancel: &CancellationToken) -> Result<(String, Option<String>), ScmFailure> {
        let tip = self
            .scm()
            .git
            .outcome(cancel, cwd, &["rev-parse", "--verify", "--quiet", &format!("refs/remotes/{requested}^{{commit}}")], &RunOptions::default())
            .await?;
        if !tip.success() {
            return Err(ScmFailure::invalid("branch", format!("an existing remote branch, not {requested}")));
        }
        let branch = requested.split_once('/').map_or(requested, |(_, rest)| rest).to_owned();
        let tracking = if self.branch_commit(cwd, &branch, cancel).await?.is_none() { Some(requested.to_owned()) } else { None };
        Ok((branch, tracking))
    }

    async fn assert_branch_unoccupied(&self, facts: &RepoFacts, branch: &str, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let cwd = &facts.project_path;
        let mut holder: Option<GitWorktree> = self
            .list_git_worktrees(cwd, cancel)
            .await?
            .into_iter()
            .find(|w| w.branch.as_deref() == Some(branch) && !same(&w.path, &facts.top_level.to_string_lossy()));
        // What is left of a checkout of Mixdog's own holds nothing; anybody else's can be on a drive that is away.
        if let Some(left) = holder.as_ref().filter(|h| h.prunable).map(|h| h.path.clone())
            && self.find_by_path(&left, cancel).await?.is_none()
        {
            let (common, data) = (facts.common_dir.clone(), self.data_dir().to_path_buf());
            let dropped = on_lane(self.scm().lane, cancel, move || prune_own_registrations(&common, &data)).await?;
            holder = holder.filter(|_| !dropped.iter().any(|path| same(&path.to_string_lossy(), &left)));
        }
        if let Some(holder) = holder {
            let record = self.find_by_path(&holder.path, cancel).await?;
            let owner = record.and_then(|r| r.owner_session_id);
            return Err(errors::branch_occupied(branch.to_owned(), Some(holder.path), Some(if owner.is_some() { "session" } else { "external" }), owner));
        }
        self.assert_branch_not_archived(&facts.common_dir, branch, cancel).await
    }

    /// `WORKTREE_BRANCH_OCCUPIED` for the branch of an archived worktree, which comes back on it as it was left.
    pub(crate) async fn assert_branch_not_archived(&self, common_dir: &Path, branch: &str, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        match self.scm().archived_on(common_dir, branch, cancel).await? {
            Some(entry) => Err(errors::branch_occupied(branch.to_owned(), Some(entry.record.path), Some("session"), entry.record.owner_session_id)),
            None => Ok(()),
        }
    }

    /// Refuses, as of a checkout that stands, to merge the branch of a worktree archived with uncommitted changes.
    async fn assert_archived_clean(&self, facts: &RepoFacts, branch: &str, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        match self.scm().archived_on(&facts.common_dir, branch, cancel).await?.and_then(|entry| entry.saved).filter(|saved| saved.dirty > 0) {
            Some(saved) => Err(errors::merge_source_dirty("", saved.dirty)),
            None => Ok(()),
        }
    }

    /// Merges a worktree's branch into the project folder's checked-out `target`. `project_path`
    /// (when given) is the destination the caller guarded and the user confirmed: a record of
    /// another project folder is `WORKTREE_PROJECT_MISMATCH`.
    pub async fn merge_worktree_into_project(
        &self,
        entry_id: &str,
        target: &str,
        confirmed: bool,
        project_path: Option<&Path>,
        cancel: &CancellationToken,
    ) -> Result<Value, ScmFailure> {
        let missing = || errors::missing(Some(entry_id.to_owned()), None, None);
        let found = self.record(cancel, entry_id).await?.filter(|r| r.state == "ready").ok_or_else(missing)?;
        let repo = self.scm().open(Path::new(&found.project_path), cancel).await?;
        let _lock = repo.lock_repository().await?;
        let mut current = self.record(cancel, entry_id).await?.filter(|r| r.state == "ready").ok_or_else(missing)?;
        if let Some(project) = project_path
            && !same(&current.project_path, &project.to_string_lossy())
        {
            return Err(errors::project_mismatch(current.id.clone(), current.project_path.clone(), project.to_string_lossy().into_owned()));
        }
        let source = self.checked_out_branch_of(&current, cancel).await?.ok_or_else(missing)?;
        let result = self.scm().merge_branch_into_checkout(cancel, Path::new(&current.project_path), &source, Some(target), confirmed, None).await?;
        if result.merged && current.merge_target.as_deref() != Some(target) {
            current.merge_target = Some(target.to_owned());
            self.put_record(cancel, current).await?;
        }
        repo.touched();
        Ok(result.to_json())
    }

    /// Merges any local branch `source` into the project folder's `target` (the source-control
    /// dock), with the same preflight and `--no-ff` backend as a worktree merge.
    pub async fn merge_branch_into_project(
        &self,
        project: &Path,
        source: &str,
        target: &str,
        confirmed: bool,
        cancel: &CancellationToken,
    ) -> Result<Value, ScmFailure> {
        let facts = self.inspect_repo(project, cancel).await?;
        let repo = self.scm().open(&facts.project_path, cancel).await?;
        let _lock = repo.lock_repository().await?;
        self.assert_archived_clean(&facts, source, cancel).await?;
        let result = self.scm().merge_branch_into_checkout(cancel, &facts.project_path, source, Some(target), confirmed, None).await?;
        repo.touched();
        Ok(result.to_json())
    }

    async fn inspect_branch(&self, project: &Path, branch: &str, cancel: &CancellationToken) -> Result<(RepoFacts, ProjectBranchState), ScmFailure> {
        let facts = self.inspect_repo(project, cancel).await?;
        if !self.valid_branch_name(&facts.project_path, branch, cancel).await? {
            return Err(ScmFailure::invalid("branch", "a valid local branch name"));
        }
        // Both tips in one read when both exist; otherwise each on its own (Node `inspect`).
        let pair = match &facts.current_branch {
            Some(current) => self.branch_commit_pair(&facts.project_path, branch, current, cancel).await?,
            None => None,
        };
        let commit = match &pair {
            Some((first, _)) => Some(first.clone()),
            None => self.branch_commit(&facts.project_path, branch, cancel).await?,
        }
        .ok_or_else(errors::branch_missing)?;
        let holder = self.list_git_worktrees(&facts.project_path, cancel).await?.into_iter().find(|w| w.branch.as_deref() == Some(branch) && !w.prunable);
        let record = match &holder {
            Some(h) => self.find_by_path(&h.path, cancel).await?,
            None => None,
        };
        let target = facts.current_branch.clone();
        let target_commit = match (&pair, &target) {
            (Some((_, second)), _) => Some(second.clone()),
            (None, Some(t)) => self.branch_commit(&facts.project_path, t, cancel).await?,
            (None, None) => None,
        };
        let kind = match &holder {
            Some(h) if same(&h.path, &facts.top_level.to_string_lossy()) => "project",
            Some(_) if record.is_some() => "managed",
            Some(_) => "external",
            None => "free",
        };
        let state = ProjectBranchState {
            branch: branch.to_owned(),
            commit,
            target,
            target_commit,
            path: holder.map(|h| h.path),
            worktree_id: record.map(|r| r.id),
            kind,
        };
        Ok((facts, state))
    }

    pub async fn inspect_project_branch(&self, project: &Path, branch: &str, cancel: &CancellationToken) -> Result<ProjectBranchState, ScmFailure> {
        let facts = self.inspect_repo(project, cancel).await?;
        let repo = self.scm().open(&facts.project_path, cancel).await?;
        let _lock = repo.lock_repository().await?;
        Ok(self.inspect_branch(project, branch, cancel).await?.1)
    }

    /// A merge confirmed by its target branch only (the dock, a session merging its own
    /// checkout): the identities inspected now are the confirmed ones, and the merge then takes
    /// the one guarded path.
    pub async fn merge_confirmed_target(
        &self,
        project: &Path,
        branch: &str,
        target: Option<&str>,
        admission: &dyn FolderAdmission,
        cancel: &CancellationToken,
    ) -> Result<Value, ScmFailure> {
        let state = self.inspect_project_branch(project, branch, cancel).await?;
        let Some(current) = state.target.clone() else {
            return Err(errors::unsupported_repo(Some(project.to_string_lossy().into_owned()), None));
        };
        if target.is_some_and(|t| t != current) {
            let message = format!("The project folder is now on \"{current}\"; confirm the merge again.");
            return Err(errors::target_mismatch_text(message, target.map(str::to_owned), Some(current), None, None));
        }
        self.manage_project_branch(
            ManageRequest {
                project_path: project.to_path_buf(),
                branch: branch.to_owned(),
                action: "merge".into(),
                commit: state.commit,
                target: state.target,
                target_commit: state.target_commit,
                confirmed: true,
                force: false,
            },
            admission,
            cancel,
        )
        .await
    }

    /// The one guarded path of every merge, folder cleanup and branch deletion.
    pub async fn manage_project_branch(
        &self,
        request: ManageRequest,
        admission: &dyn FolderAdmission,
        cancel: &CancellationToken,
    ) -> Result<Value, ScmFailure> {
        if !request.confirmed {
            return Err(errors::confirm_required());
        }
        if !matches!(request.action.as_str(), "merge" | "remove-worktree" | "delete-branch") {
            // Node throws a plain TypeError here, not an input-shape refusal.
            return Err(ScmFailure::git("Unknown branch action."));
        }
        let removing = request.action == "remove-worktree";
        let (initial_facts, initial) = self.inspect_branch(&request.project_path, &request.branch, cancel).await?;
        let mut folders: Vec<PathBuf> = Vec::new();
        if request.action == "merge" {
            folders.push(initial_facts.top_level.clone());
            folders.extend(initial.path.as_deref().map(PathBuf::from));
        } else if removing {
            folders.extend(initial.path.as_deref().map(PathBuf::from));
        }
        folders.dedup();
        let admitted = admission.admit(&folders, removing).await?;
        let repo = self.scm().open(&initial_facts.project_path, cancel).await?;
        let _lock = repo.lock_repository().await?;
        let (facts, state) = self.inspect_branch(&request.project_path, &request.branch, cancel).await?;
        if state.commit != request.commit
            || state.path != initial.path
            || (!removing && (state.target != request.target || state.target_commit != request.target_commit))
        {
            return Err(errors::branch_revision_conflict());
        }
        let record = match &state.worktree_id {
            Some(id) => self.record(cancel, id).await?,
            None => None,
        };
        if let Some(record) = &record {
            let own = std::process::id();
            let leases = self.leases_of(record, cancel).await?;
            // The admission of a removal names the sessions that have their place in the folder.
            let stays = |session: &String| removing && admitted.retained_session_ids.contains(session);
            if leases.iter().any(|l| pid_alive_or_unknown(l.owner.pid) && (l.owner.pid != Some(own) || stays(&l.owner.session_id))) {
                return Err(errors::busy(errors::RefusalReason::WorkspaceLease));
            }
        }
        if removing {
            let removal = self.removable_worktree_request(record, &state, &admitted.retained_session_ids, cancel).await?;
            drop(_lock);
            return self.remove_managed(removal, cancel).await;
        }
        let Some(target) = request.target.clone().filter(|t| *t != request.branch) else {
            return Err(errors::target_mismatch_text("Select a different source branch.".to_owned(), None, None, None, None));
        };
        if request.action == "delete-branch" {
            return self.delete_project_branch(&request, &state, &facts, &target, &repo, cancel).await;
        }
        let merged = self.merge_managed_branch(&request, &state, record.as_ref(), &facts, &target, cancel).await?;
        repo.touched();
        Ok(merged)
    }

    /// The safe-only removal of the managed worktree a branch row stands for, once it is unused and no session retains it.
    async fn removable_worktree_request(
        &self,
        record: Option<crate::worktree::registry::WorktreeRecord>,
        state: &ProjectBranchState,
        retained_session_ids: &[String],
        cancel: &CancellationToken,
    ) -> Result<crate::worktree::removal::RemoveRequest, ScmFailure> {
        let Some(record) = record.filter(|r| {
            state.kind == "managed"
                && Path::new(&r.path).exists()
                && (r.state == "ready" || (r.state == "deleting" && r.extra.get("deleting").and_then(|d| d.get("safeOnly")) == Some(&Value::Bool(true))))
        }) else {
            // Node's `worktreeError` with its own text and no details (branch-management.mjs).
            return Err(errors::coded_text(errors::WORKTREE_PATH_UNSAFE, "Only an unused Mixdog-managed worktree can be removed."));
        };
        let mut users: Vec<String> = Vec::new();
        for id in record.owner_session_id.iter().chain(record.shared_session_ids.iter()) {
            if retained_session_ids.contains(id) && !users.contains(id) {
                users.push(id.clone());
            }
        }
        if !users.is_empty() {
            return Err(errors::retained_by(users));
        }
        // Node's `assertWorktreeRemovable({ entryId })` leaves `sessionId` undefined, which
        // defaults to the owner: only other sessions' references refuse.
        Self::assert_not_shared(&record, record.owner_session_id.as_deref())?;
        self.assert_removable(&record, cancel).await?;
        // `removeManagedWorktree({ entryId, safeOnly: true })`: the branch-row removal keeps
        // the branch.
        Ok(crate::worktree::removal::RemoveRequest { entry_id: record.id.clone(), safe_only: true, ..Default::default() })
    }

    async fn delete_project_branch(
        &self,
        request: &ManageRequest,
        state: &ProjectBranchState,
        facts: &RepoFacts,
        target: &str,
        repo: &crate::engine::Repo,
        cancel: &CancellationToken,
    ) -> Result<Value, ScmFailure> {
        let project = &facts.project_path;
        if state.path.is_some() {
            return Err(errors::branch_checkout_held());
        }
        let common = facts.common_dir.to_string_lossy().into_owned();
        let held =
            self.all_records(cancel).await?.into_iter().any(|r| r.branch.as_deref() == Some(request.branch.as_str()) && same(&r.repo_common_dir, &common));
        if held || self.scm().archived_on(&facts.common_dir, &request.branch, cancel).await?.is_some() {
            return Err(errors::branch_retained());
        }
        let target_commit = request.target_commit.clone().unwrap_or_default();
        let merged = self.scm().git.outcome(cancel, project, &["merge-base", "--is-ancestor", &request.commit, &target_commit], &RunOptions::default()).await?;
        if merged.success() {
            self.checked_git(cancel, project, &["branch", "-d", "--", &request.branch]).await?;
            repo.touched();
            return Ok(json!({ "deleted": true, "branch": request.branch }));
        }
        if !request.force {
            return Err(errors::branch_unmerged(request.commit.clone(), target));
        }
        // Unmerged work the user confirmed dropping: only while the branch is still at the
        // commit the user saw.
        self.force_delete_branch(project, &request.branch, &request.commit, cancel).await?;
        repo.touched();
        Ok(json!({ "deleted": true, "branch": request.branch, "forced": true }))
    }

    async fn merge_managed_branch(
        &self,
        request: &ManageRequest,
        state: &ProjectBranchState,
        record: Option<&crate::worktree::registry::WorktreeRecord>,
        facts: &RepoFacts,
        target: &str,
        cancel: &CancellationToken,
    ) -> Result<Value, ScmFailure> {
        let project = &facts.project_path;
        if let Some(source_path) = &state.path {
            let source = Path::new(source_path);
            let operation = self.scm().open(source, cancel).await.ok().and_then(|r| crate::repo::operation_in_progress(&r.identity.git_dir));
            let dirty = match record {
                Some(record) => self.dirty_paths(record, cancel).await?,
                None => self.scm().uncommitted_paths(cancel, source).await?,
            };
            if operation.is_some() || !dirty.is_empty() {
                return Err(errors::merge_source_dirty(operation.map_or("", crate::repo::operation_verb), dirty.len() as u64));
            }
        }
        self.assert_archived_clean(facts, &request.branch, cancel).await?;
        let merged = self.scm().merge_branch_into_checkout(cancel, project, &request.branch, Some(target), true, None).await?;
        // A managed worktree remembers where it was merged (its later removal checks against it).
        if merged.merged
            && let Some(id) = &state.worktree_id
            && let Some(mut current) = self.record(cancel, id).await?
            && current.merge_target.as_deref() != Some(target)
        {
            current.merge_target = Some(target.to_owned());
            self.put_record(cancel, current).await?;
        }
        Ok(merged.to_json())
    }

    /// Deletes a branch with unmerged work the user confirmed dropping, as `git branch -D`
    /// does, but only while it still is at `expected_head`.
    pub async fn force_delete_branch(&self, cwd: &Path, name: &str, expected_head: &str, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let git = &self.scm().git;
        let checked_out = |rows: Vec<GitWorktree>| rows.iter().any(|w| w.branch.as_deref() == Some(name));
        if checked_out(self.list_git_worktrees(cwd, cancel).await?) {
            return Err(errors::branch_occupied(name.to_owned(), None, None, None));
        }
        let reference = format!("refs/heads/{name}");
        if !git.succeeds(cancel, cwd, &["update-ref", "-d", &reference, expected_head]).await? {
            return Err(errors::revision_conflict(None));
        }
        if checked_out(self.list_git_worktrees(cwd, cancel).await?) {
            // A checkout appeared meanwhile: put the branch back.
            git.outcome(cancel, cwd, &["update-ref", &reference, expected_head, ""], &RunOptions::default()).await?;
            return Err(errors::branch_occupied(name.to_owned(), None, None, None));
        }
        // As `git branch -D` does; a stale section is harmless.
        git.outcome(cancel, cwd, &["config", "--remove-section", &format!("branch.{name}")], &RunOptions::default()).await?;
        Ok(())
    }
}
