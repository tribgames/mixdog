//! Unified merge backend: fold a branch into the branch checked out in a project folder. Shared
//! by the managed worktree merge and the Source Control dock, so both have one semantics:
//! explicit confirmation; the folder on `target` (when given) with no operation in progress and
//! no uncommitted or untracked change; `merge-tree --write-tree` previews the exact commits
//! first and a conflicting merge returns its files without touching the folder; a clean
//! preview merges with `--no-ff --no-edit`, and if that merge still fails (hook, interruption)
//! only the merge this call started is aborted and the failure is raised, never reported as
//! success. The caller holds the repository lock around the whole call.

use std::path::Path;

use mixdog_core_api::domain::repo::RepoOperation;
use tokio_util::sync::CancellationToken;

use crate::engine::Scm;
use crate::error::ScmFailure;
use crate::git::RunOptions;
use crate::git::nul_records;
use crate::repo::operation_in_progress;
use crate::repo::operation_verb;
use crate::worktree::errors;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeResult {
    pub merged: bool,
    pub commit: Option<String>,
    pub target: String,
    pub conflicts: Option<Vec<String>>,
    pub up_to_date: bool,
}

impl MergeResult {
    pub fn to_json(&self) -> serde_json::Value {
        let mut value = serde_json::json!({ "merged": self.merged, "commit": self.commit, "target": self.target });
        if let Some(conflicts) = &self.conflicts {
            value["conflicts"] = serde_json::json!(conflicts);
        }
        if self.up_to_date {
            value["upToDate"] = serde_json::json!(true);
        }
        value
    }
}

/// `(code, path)` of each record of `git status --porcelain=v1 -z` (`!!`: an ignored path);
/// a rename's origin follows its record and is skipped.
pub fn parse_status_entries(text: &str) -> Vec<(String, String)> {
    let mut entries = Vec::new();
    let mut records = nul_records(text);
    while let Some(record) = records.next() {
        if record.len() < 4 {
            continue;
        }
        let code = &record[..2];
        entries.push((code.to_owned(), record[3..].to_owned()));
        if code.contains('R') || code.contains('C') {
            let _origin = records.next();
        }
    }
    entries
}

/// Changed and untracked paths of a porcelain v1 listing.
pub fn parse_status_paths(text: &str) -> Vec<String> {
    parse_status_entries(text).into_iter().map(|(_, path)| path).collect()
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use tokio_util::sync::CancellationToken;

    use crate::engine::Scm;
    use crate::testing::TestProcesses;
    use crate::worktree::manager::Worktrees;

    use super::*;

    #[allow(clippy::disallowed_methods, reason = "git test fixture setup")]
    fn git(cwd: &Path, args: &[&str]) -> String {
        let out = crate::git_launch::std_command()
            .current_dir(cwd)
            .env("GIT_AUTHOR_NAME", "Mixdog Test")
            .env("GIT_AUTHOR_EMAIL", "test@mixdog.local")
            .env("GIT_COMMITTER_NAME", "Mixdog Test")
            .env("GIT_COMMITTER_EMAIL", "test@mixdog.local")
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .unwrap_or_else(|e| panic!("git {args:?} failed to spawn: {e}"));
        assert!(out.status.success(), "git {args:?} failed: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    fn make_worktrees(data: &Path) -> Worktrees {
        let scm = Scm::new(TestProcesses::shared(), mixdog_rt::testing::tokens().maintenance_io, data.to_path_buf());
        Worktrees::new(scm, data.to_path_buf())
    }

    #[test]
    fn status_paths_skip_a_renames_origin() {
        let paths = parse_status_paths(" M a.txt\0R  new.txt\0old.txt\0?? b.txt\0");
        assert_eq!(paths, ["a.txt", "new.txt", "b.txt"]);
    }

    #[tokio::test]
    #[allow(clippy::disallowed_methods, reason = "temp dir test fixture")]
    async fn tag_collision_branch_name_matches_symbolic_ref_and_merges_cleanly() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-b", "main"]);
        // The merge under test commits through the product, which takes the identity from the repository.
        git(&repo, &["config", "user.name", "Mixdog Test"]);
        git(&repo, &["config", "user.email", "test@mixdog.local"]);
        std::fs::write(repo.join("a.txt"), "base\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "base"]);
        // Colliding tag with the same name as the checked-out branch makes `--short` yield `heads/main`.
        git(&repo, &["tag", "main"]);
        git(&repo, &["checkout", "-b", "feat"]);
        std::fs::write(repo.join("b.txt"), "feat\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "feat"]);
        git(&repo, &["checkout", "main"]);

        let wt = make_worktrees(&data);
        let cancel = CancellationToken::new();
        assert_eq!(wt.scm().checked_out_branch(&cancel, &repo).await.unwrap().as_deref(), Some("heads/main"));
        let facts = wt.inspect_repo(&repo, &cancel).await.unwrap();
        assert_eq!(facts.current_branch.as_deref(), Some("heads/main"));

        let merged = wt.scm().merge_branch_into_checkout(&cancel, &repo, "feat", Some("heads/main"), true, None).await.unwrap();
        assert!(merged.merged);
        assert_eq!(merged.target, "heads/main");
        assert!(repo.join("b.txt").exists());
    }

    #[tokio::test]
    #[allow(clippy::disallowed_methods, reason = "temp dir test fixture")]
    async fn branch_named_head_detached_remote_ref_and_unborn_match_symbolic_ref() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let data = tmp.path().join("data");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-b", "main"]);

        let wt = make_worktrees(&data);
        let cancel = CancellationToken::new();
        // Unborn / orphan branch: symbolic-ref returns the branch, head_commit_and_tree returns None.
        assert_eq!(wt.scm().checked_out_branch(&cancel, &repo).await.unwrap().as_deref(), Some("main"));
        assert_eq!(wt.scm().head_commit_and_tree(&cancel, &repo).await.unwrap(), None);

        std::fs::write(repo.join("a.txt"), "c1\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "c1"]);
        let c1 = git(&repo, &["rev-parse", "HEAD^{commit}"]).trim().to_owned();
        let t1 = git(&repo, &["rev-parse", "HEAD^{tree}"]).trim().to_owned();

        // Branch literally named `HEAD` (`refs/heads/HEAD`).
        git(&repo, &["update-ref", "refs/heads/HEAD", &c1]);
        git(&repo, &["symbolic-ref", "HEAD", "refs/heads/HEAD"]);
        assert_eq!(wt.scm().checked_out_branch(&cancel, &repo).await.unwrap().as_deref(), Some("heads/HEAD"));
        let facts = wt.inspect_repo(&repo, &cancel).await.unwrap();
        assert_eq!(facts.current_branch.as_deref(), Some("heads/HEAD"));
        assert_eq!(facts.head, c1);
        assert_eq!(wt.scm().head_commit_and_tree(&cancel, &repo).await.unwrap(), Some((c1.clone(), t1)));

        // Detached at a second commit while `refs/heads/HEAD` still points at `c1`.
        git(&repo, &["checkout", "main"]);
        std::fs::write(repo.join("a.txt"), "c2\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "c2"]);
        let c2 = git(&repo, &["rev-parse", "HEAD^{commit}"]).trim().to_owned();
        let t2 = git(&repo, &["rev-parse", "HEAD^{tree}"]).trim().to_owned();
        git(&repo, &["checkout", "--detach", &c2]);
        assert_eq!(wt.scm().checked_out_branch(&cancel, &repo).await.unwrap(), None);
        let detached = wt.inspect_repo(&repo, &cancel).await.unwrap();
        assert_eq!(detached.current_branch, None);
        assert_eq!(detached.head, c2);
        assert_eq!(wt.scm().head_commit_and_tree(&cancel, &repo).await.unwrap(), Some((c2.clone(), t2)));

        // HEAD pointing directly to a remote ref.
        git(&repo, &["update-ref", "refs/remotes/origin/main", &c2]);
        git(&repo, &["symbolic-ref", "HEAD", "refs/remotes/origin/main"]);
        assert_eq!(wt.scm().checked_out_branch(&cancel, &repo).await.unwrap().as_deref(), Some("origin/main"));
        let remote = wt.inspect_repo(&repo, &cancel).await.unwrap();
        assert_eq!(remote.current_branch.as_deref(), Some("origin/main"));
    }
}

impl Scm {
    async fn outcome(&self, cancel: &CancellationToken, cwd: &Path, args: &[&str]) -> Result<crate::exec::ExecOutput, ScmFailure> {
        self.git.outcome(cancel, cwd, args, &RunOptions::default()).await
    }

    async fn rev_parse(&self, cancel: &CancellationToken, cwd: &Path, rev: &str) -> Result<Option<String>, ScmFailure> {
        let output = self.outcome(cancel, cwd, &["rev-parse", "--verify", "--quiet", rev]).await?;
        Ok(output.success().then(|| output.stdout_text().lines().next().unwrap_or("").trim().to_owned()))
    }

    pub(crate) async fn checked_out_branch(&self, cancel: &CancellationToken, cwd: &Path) -> Result<Option<String>, ScmFailure> {
        let output = self.outcome(cancel, cwd, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await?;
        let name = output.stdout_text().lines().next().unwrap_or("").trim().to_owned();
        Ok((output.success() && !name.is_empty()).then_some(name))
    }

    /// Resolves `(HEAD^{commit}, HEAD^{tree})` in one `git rev-parse` process.
    /// Returns `None` when HEAD is unborn (no commits yet).
    pub(crate) async fn head_commit_and_tree(&self, cancel: &CancellationToken, cwd: &Path) -> Result<Option<(String, String)>, ScmFailure> {
        let output = self.outcome(cancel, cwd, &["rev-parse", "--quiet", "HEAD^{commit}", "HEAD^{tree}", "--"]).await?;
        if !output.success() {
            return Ok(None);
        }
        let text = output.stdout_text();
        let mut lines = text.lines().map(str::trim);
        let head = lines.next().unwrap_or("");
        let tree = lines.next().unwrap_or("");
        if head.is_empty() || head == "--" || tree.is_empty() || tree == "--" {
            return Ok(None);
        }
        Ok(Some((head.to_owned(), tree.to_owned())))
    }

    /// Changed and untracked paths of the folder, for the clean-target checks.
    pub(crate) async fn uncommitted_paths(&self, cancel: &CancellationToken, cwd: &Path) -> Result<Vec<String>, ScmFailure> {
        let args = ["status", "--porcelain=v1", "-z", "--untracked-files=normal"];
        let output = self.outcome(cancel, cwd, &args).await?;
        if !output.success() {
            return Err(ScmFailure::git(format!("git status failed: {}", output.stderr_text().trim())));
        }
        Ok(parse_status_paths(&output.stdout_text()))
    }

    /// The project folder's changes as worktree creation counts them (`Worktrees::uncommitted_changes`): every untracked file but the
    /// project's own untracked identity marker (`<project>/.mixdog/project.id`), which a registered project always has.
    async fn project_changes(&self, cancel: &CancellationToken, cwd: &Path) -> Result<Vec<String>, ScmFailure> {
        let prefix = self.outcome(cancel, cwd, &["rev-parse", "--show-prefix"]).await?;
        let identity = crate::worktree::carry::identity_path(prefix.stdout_text().trim().trim_end_matches('/'));
        let args = ["status", "--porcelain=v1", "-z", "--untracked-files=all"];
        let output = self.outcome(cancel, cwd, &args).await?;
        if !output.success() {
            return Err(ScmFailure::git(format!("git status failed: {}", output.stderr_text().trim())));
        }
        let files: Vec<String> =
            parse_status_entries(&output.stdout_text()).into_iter().filter(|(code, path)| !(code == "??" && *path == identity)).map(|(_, path)| path).collect();
        // The paths are named as Node's `uncommittedPaths` names them (an untracked folder once, not file by file); a folder
        // that holds nothing but the identity marker is not a change.
        let listed = self.uncommitted_paths(cancel, cwd).await?;
        Ok(listed.into_iter().filter(|path| files.iter().any(|file| file == path || (path.ends_with('/') && file.starts_with(path.as_str())))).collect())
    }

    pub async fn merge_branch_into_checkout(
        &self,
        cancel: &CancellationToken,
        cwd: &Path,
        source: &str,
        target: Option<&str>,
        confirmed: bool,
        message: Option<&str>,
    ) -> Result<MergeResult, ScmFailure> {
        if !confirmed {
            return Err(errors::confirm_required());
        }
        let source_name = source.trim();
        if source_name.is_empty() || source_name.starts_with('-') {
            return Err(errors::merge_failed("source-invalid", None, None));
        }
        let (current, git_dir) = self.clean_merge_target(cancel, cwd, target).await?;
        let Some(head) = self.rev_parse(cancel, cwd, "HEAD^{commit}").await? else {
            return Err(errors::merge_failed("target-empty", None, None));
        };
        let peeled = format!("{source_name}^{{commit}}");
        let Some(source_commit) = self.rev_parse(cancel, cwd, &peeled).await? else {
            return Err(errors::merge_failed("source-missing", Some(source_name.to_owned()), None));
        };
        if self.outcome(cancel, cwd, &["merge-base", "--is-ancestor", &source_commit, &head]).await?.success() {
            return Ok(MergeResult { merged: true, commit: Some(head), target: current, conflicts: None, up_to_date: true });
        }
        if let Some(conflicts) = self.preview_conflicts(cancel, cwd, &head, &source_commit).await? {
            return Ok(MergeResult { merged: false, commit: None, target: current, conflicts: Some(conflicts), up_to_date: false });
        }
        // Nothing Mixdog runs can move the folder while the caller holds the repository lock;
        // an outside process still could, so verify again.
        if self.rev_parse(cancel, cwd, "HEAD^{commit}").await?.as_deref() != Some(head.as_str())
            || self.checked_out_branch(cancel, cwd).await?.as_deref() != Some(current.as_str())
        {
            let message = "The project folder changed during the merge; try again.".to_owned();
            return Err(errors::target_mismatch_text(message, None, None, Some(current), None));
        }
        let default_message = format!("Merge branch '{source_name}' into {current}");
        self.run_merge(cancel, cwd, &git_dir, &source_commit, message.unwrap_or(&default_message)).await?;
        let commit = self.rev_parse(cancel, cwd, "HEAD^{commit}").await?;
        let second_parent = self.rev_parse(cancel, cwd, "HEAD^2").await?;
        if commit.is_none() || commit.as_deref() == Some(head.as_str()) || second_parent.as_deref() != Some(source_commit.as_str()) {
            return Err(errors::merge_failed("unexpected-head", None, None));
        }
        Ok(MergeResult { merged: true, commit, target: current, conflicts: None, up_to_date: false })
    }

    /// The checked-out branch and git dir of a folder that may take a merge: on `target` when
    /// given, on a branch, with no operation in progress and no uncommitted change.
    async fn clean_merge_target(&self, cancel: &CancellationToken, cwd: &Path, target: Option<&str>) -> Result<(String, std::path::PathBuf), ScmFailure> {
        let current = self.checked_out_branch(cancel, cwd).await?;
        if let Some(target) = target
            && Some(target) != current.as_deref()
        {
            let message = format!("The project folder is on {}, not {target}; reload and try again.", current.as_deref().unwrap_or("a detached HEAD"));
            return Err(errors::target_mismatch_text(message, None, None, Some(target.to_owned()), current.clone()));
        }
        let Some(current) = current else {
            return Err(errors::merge_failed("detached-head", None, None));
        };
        let git_dir = crate::repo::discover(cwd)?.git_dir;
        if let Some(operation) = operation_in_progress(&git_dir) {
            return Err(errors::merge_target_dirty(operation_verb(operation), Vec::new(), None));
        }
        let dirty = self.project_changes(cancel, cwd).await?;
        if !dirty.is_empty() {
            return Err(errors::merge_target_dirty("", dirty.iter().take(50).cloned().collect(), Some(dirty.len() as u64)));
        }
        Ok((current, git_dir))
    }

    /// The files a merge of `source_commit` into `head` would conflict in; `None` for a clean merge.
    async fn preview_conflicts(&self, cancel: &CancellationToken, cwd: &Path, head: &str, source_commit: &str) -> Result<Option<Vec<String>>, ScmFailure> {
        let preview = self.outcome(cancel, cwd, &["merge-tree", "--write-tree", "--name-only", "--no-messages", "-z", head, source_commit]).await?;
        if preview.code == Some(1) {
            let mut conflicts: Vec<String> = Vec::new();
            for path in preview.stdout_text().split('\0').skip(1).filter(|p| !p.is_empty()) {
                if !conflicts.iter().any(|known| known == path) {
                    conflicts.push(path.to_owned());
                }
            }
            return Ok(Some(conflicts));
        }
        if !preview.success() {
            return Err(ScmFailure::git(format!("git merge-tree failed (exit {}): {}", preview.code.unwrap_or(-1), preview.stderr_text().trim())));
        }
        Ok(None)
    }

    /// `git merge --no-ff`; a failure aborts the merge this call started and is raised.
    async fn run_merge(&self, cancel: &CancellationToken, cwd: &Path, git_dir: &Path, source_commit: &str, message: &str) -> Result<(), ScmFailure> {
        let merged = self.outcome(cancel, cwd, &["merge", "--no-ff", "--no-edit", "-m", message, source_commit]).await?;
        if merged.success() {
            return Ok(());
        }
        // No operation was in progress before this call, so a MERGE_HEAD now is the merge
        // this call started.
        let started = operation_in_progress(git_dir) == Some(RepoOperation::Merge);
        let aborted = started && self.outcome(cancel, cwd, &["merge", "--abort"]).await?.success();
        let diagnostic = [merged.stderr_text(), merged.stdout_text()]
            .iter()
            .map(|text| text.trim().to_owned())
            .find(|text| !text.is_empty())
            .unwrap_or_else(|| "no diagnostic".to_owned());
        let outcome = if aborted { " (the merge was aborted; the project folder is unchanged)" } else { "" };
        let message = format!("git merge failed (exit {}): {diagnostic}{outcome}", merged.code.map_or_else(|| "undefined".to_owned(), |code| code.to_string()));
        Err(errors::merge_failed_with_output(message, aborted))
    }
}
