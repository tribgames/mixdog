//! What a worktree holds that is not elsewhere yet: unmerged commits and dirty paths. "Merged"
//! is measured against the merge target's tip, else the base commit; commits are measured from
//! the checkout's HEAD (detached or not), so no branch name decides it.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::collections::BTreeMap;
use std::path::Path;
use std::path::PathBuf;

use serde_json::json;
use sha2::Digest;
use sha2::Sha256;
use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;
use crate::git::RunOptions;
use crate::repo::hex;
use crate::repo::on_lane;
use crate::worktree::include;
use crate::worktree::manager::Worktrees;
use crate::worktree::merge::parse_status_entries;
use crate::worktree::no_index_refresh;
use crate::worktree::registry::WorktreeRecord;
use crate::worktree::removal::below;

/// Paths a cleanup preview lists.
pub const DIRTY_CHOICE_PREVIEW: usize = 50;
const IDENTITY_FILE: &str = ".mixdog/project.id";

/// The size up to which a file's stamp holds its contents: what people write is below it, and the question before a deletion waits
/// for the reading.
const READ_WHOLE: u64 = 1024 * 1024;

/// What each file or folder is like, by its path in the checkout. `None`: that cannot be told, so it is never the same.
pub(crate) type Files = BTreeMap<String, Option<String>>;

/// The stamp of a file that is not there.
pub(crate) const GONE: &str = "gone";

/// Of a file its size, time and contents; of a folder the names, sizes and times of all below it. Links are not followed. For a
/// list (`listed`) neither is a file read nor a folder walked.
pub(crate) fn stamp_of(path: &Path, listed: bool) -> Option<String> {
    let alone = match std::fs::symlink_metadata(path) {
        Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => return Some(GONE.to_owned()),
        found => found.ok()?.is_file() && !listed,
    };
    let (mut hash, mut due) = (Sha256::new(), vec![path.to_path_buf()]);
    while let Some(at) = due.pop() {
        mixdog_rt::job_progress();
        let meta = std::fs::symlink_metadata(&at).ok()?;
        let name = at.strip_prefix(path).ok()?.to_str()?;
        if meta.file_type().is_symlink() {
            hash.update(format!("l\0{name}\0{}\n", std::fs::read_link(&at).ok()?.to_str()?));
        } else if meta.is_dir() {
            if include::is_junction(&meta) {
                return None;
            }
            if listed {
                hash.update(format!("d\0{name}\0{:?}\n", meta.modified().ok()?));
                break;
            }
            hash.update(format!("d\0{name}\n"));
            let mut held = std::fs::read_dir(&at).ok()?.map(|entry| entry.map(|entry| entry.path())).collect::<std::io::Result<Vec<_>>>().ok()?;
            held.sort();
            due.append(&mut held);
        } else {
            let written = meta.modified().ok()?.duration_since(std::time::UNIX_EPOCH).map_or(0, |at| at.as_nanos());
            hash.update(format!("f\0{name}\0{}\0{written}\n", meta.len()));
            if alone && meta.len() <= READ_WHOLE {
                hash.update(std::fs::read(&at).ok()?);
            }
        }
    }
    Some(hex(&hash.finalize()))
}

/// Stands for the work a checkout holds: the commit it is at, its unmerged commits and its files. `None` where part of that
/// cannot be told.
pub(crate) fn stamp_of_work(tip: Option<&str>, unmerged: &[String], files: &Files) -> Option<String> {
    let files = files.iter().map(|(path, now)| Some((path, now.as_deref()?))).collect::<Option<Vec<_>>>()?;
    Some(hex(&Sha256::digest(json!([tip?, unmerged, files]).to_string())))
}

fn repo_cwd(record: &WorktreeRecord) -> PathBuf {
    PathBuf::from(&record.project_path)
}

impl Worktrees {
    pub(crate) async fn branch_commit(&self, cwd: &Path, branch: &str, cancel: &CancellationToken) -> Result<Option<String>, ScmFailure> {
        let spec = format!("refs/heads/{branch}^{{commit}}");
        let out = self.scm().git.outcome(cancel, cwd, &["rev-parse", "--verify", "--quiet", &spec], &RunOptions::default()).await?;
        Ok(out.success().then(|| out.stdout_text().lines().next().unwrap_or("").trim().to_owned()))
    }

    /// The merge target's tip, else the base commit.
    async fn merge_reference(&self, record: &WorktreeRecord, cancel: &CancellationToken) -> Result<Option<String>, ScmFailure> {
        if let Some(target) = &record.merge_target
            && let Some(tip) = self.branch_commit(&repo_cwd(record), target, cancel).await?
        {
            return Ok(Some(tip));
        }
        Ok(record.base_commit.clone())
    }

    /// The commit the checkout is at, or the branch tip when the folder is already gone, and its unmerged commits. A snapshot has
    /// no branch, so nothing of it can be unmerged.
    pub(crate) async fn checkout_unmerged(&self, record: &WorktreeRecord, cancel: &CancellationToken) -> Result<(Option<String>, Vec<String>), ScmFailure> {
        let Some(branch) = &record.branch else {
            return Ok((None, Vec::new()));
        };
        let path = PathBuf::from(&record.path);
        let present = !self.is_gone(&path);
        let tip = if present {
            let head = self.scm().git.outcome(cancel, &path, &["rev-parse", "--verify", "-q", "HEAD"], &RunOptions::read()).await?;
            if head.success() { Some(head.stdout_text().trim().to_owned()) } else { self.branch_commit(&repo_cwd(record), branch, cancel).await? }
        } else {
            self.branch_commit(&repo_cwd(record), branch, cancel).await?
        };
        if present && tip.is_none() {
            // A checkout git names no commit for: what it holds is unknown, so it counts as work.
            return Ok((None, vec!["unknown".to_owned()]));
        }
        let commits = self.unmerged_commits(record, tip.as_deref(), cancel).await?;
        Ok((tip, commits))
    }

    /// Commits of `tip` the merge reference lacks; none when their changes are all in it. With no reference to measure them against
    /// they count as work.
    pub(crate) async fn unmerged_commits(&self, record: &WorktreeRecord, tip: Option<&str>, cancel: &CancellationToken) -> Result<Vec<String>, ScmFailure> {
        let Some(tip) = tip.filter(|tip| !tip.is_empty()) else {
            return Ok(Vec::new());
        };
        let Some(reference) = self.merge_reference(record, cancel).await? else {
            return Ok(vec!["unknown".to_owned()]);
        };
        self.commits_missing_from(&repo_cwd(record), tip, &reference, cancel).await
    }

    /// Commits of `tip` that `reference` lacks; none when their changes are all in it.
    async fn commits_missing_from(&self, cwd: &Path, tip: &str, reference: &str, cancel: &CancellationToken) -> Result<Vec<String>, ScmFailure> {
        let listed = self.scm().git.run(cancel, cwd, &["rev-list", tip, "--not", reference]).await?;
        let commits: Vec<String> = listed.lines().map(|line| line.trim().to_owned()).filter(|line| !line.is_empty()).collect();
        if commits.is_empty() || self.changes_contained_in(cwd, tip, reference, cancel).await? {
            return Ok(Vec::new());
        }
        Ok(commits)
    }

    /// What `paths` of the checkout are like now, `listed` as far as a list tells it.
    pub(crate) async fn files_now(&self, record: &WorktreeRecord, paths: Vec<String>, listed: bool, cancel: &CancellationToken) -> Result<Files, ScmFailure> {
        let base = PathBuf::from(&record.path);
        on_lane(self.scm().lane, cancel, move || {
            // The verbatim form reaches the names the plain one cannot.
            let base = std::fs::canonicalize(&base).unwrap_or(base);
            let now = |rel: &str| if rel.contains('\u{fffd}') { None } else { stamp_of(&below(&base, rel), listed) };
            paths.into_iter().map(|rel| (now(&rel), rel)).map(|(now, rel)| (rel, now)).collect()
        })
        .await
    }

    /// The branch checked out in the worktree and its commit, when that commit is merged into the
    /// recorded merge target. `None` for every doubt: no recorded target or one that is gone, a
    /// detached HEAD, a branch that is the target itself, commits the target lacks.
    pub(crate) async fn merged_checkout(&self, record: &WorktreeRecord, cancel: &CancellationToken) -> Result<Option<(String, String)>, ScmFailure> {
        let Some(target) = &record.merge_target else { return Ok(None) };
        let (cwd, path) = (repo_cwd(record), PathBuf::from(&record.path));
        let Some(reference) = self.branch_commit(&cwd, target, cancel).await? else { return Ok(None) };
        let named = self.scm().git.outcome(cancel, &path, &["symbolic-ref", "--quiet", "HEAD"], &RunOptions::read()).await?;
        let name = named.stdout_text();
        let Some(branch) = name.trim().strip_prefix("refs/heads/").filter(|branch| named.success() && !branch.is_empty() && branch != target) else {
            return Ok(None);
        };
        let Some(head) = self.branch_commit(&path, branch, cancel).await? else { return Ok(None) };
        let merged = self.commits_missing_from(&cwd, &head, &reference, cancel).await?.is_empty();
        Ok(merged.then(|| (branch.to_owned(), head)))
    }

    /// Edits `git status` does not show: a file marked assume-unchanged or skip-worktree whose
    /// contents are not the staged ones, or that is gone although git was only told to assume it
    /// unchanged. A skipped file that is not there is what skipping means.
    pub(crate) async fn hidden_edits(&self, path: &Path, cancel: &CancellationToken) -> Result<Vec<String>, ScmFailure> {
        let git = &self.scm().git;
        let listing = git.text(cancel, path, &["ls-files", "-v", "-s", "-z"], &no_index_refresh()).await?;
        let mut marked: Vec<(String, String, bool, bool)> = Vec::new();
        for row in crate::git::nul_records(&listing) {
            let Some((facts, rel)) = row.split_once('\t') else { continue };
            let mut facts = facts.split(' ');
            let (tag, mode, oid) = (facts.next().unwrap_or(""), facts.next().unwrap_or(""), facts.next().unwrap_or(""));
            let assumed = tag.chars().all(|c| c.is_ascii_lowercase());
            if assumed || tag == "S" {
                marked.push((rel.to_owned(), oid.to_owned(), assumed, mode.starts_with("100")));
            }
        }
        if marked.is_empty() {
            return Ok(Vec::new());
        }
        let root = path.to_path_buf();
        let present: Vec<Option<bool>> = {
            let names: Vec<String> = marked.iter().map(|(rel, ..)| rel.clone()).collect();
            on_lane(self.scm().lane, cancel, move || {
                names
                    .iter()
                    .map(|rel| match std::fs::symlink_metadata(rel.split('/').fold(root.clone(), |p, s| p.join(s))) {
                        Ok(meta) => Some(meta.is_file()),
                        // A name git printed in another encoding is not "not there".
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !rel.contains('\u{fffd}') => None,
                        Err(_) => Some(false),
                    })
                    .collect()
            })
            .await?
        };
        let mut edited = Vec::new();
        let mut compared: Vec<(String, String)> = Vec::new();
        for ((rel, oid, assumed, regular), present) in marked.into_iter().zip(present) {
            match present {
                None if !assumed => {}
                Some(true) if regular => compared.push((rel, oid)),
                _ => edited.push(rel),
            }
        }
        for batch in compared.chunks(100) {
            let mut args = vec!["hash-object", "--"];
            args.extend(batch.iter().map(|(rel, _)| rel.as_str()));
            let hashed = git.text(cancel, path, &args, &no_index_refresh()).await?;
            let mut ids = hashed.lines();
            edited.extend(batch.iter().filter(|(_, oid)| ids.next().map(str::trim) != Some(oid.as_str())).map(|(rel, _)| rel.clone()));
        }
        Ok(edited)
    }

    async fn changes_contained_in(&self, cwd: &Path, tip: &str, reference: &str, cancel: &CancellationToken) -> Result<bool, ScmFailure> {
        let git = &self.scm().git;
        let merges = git.outcome(cancel, cwd, &["rev-list", "--count", "--merges", tip, "--not", reference], &RunOptions::read()).await?;
        if !merges.success() || merges.stdout_text().trim().parse::<u64>().unwrap_or(1) != 0 {
            return Ok(false);
        }
        let merged = git.outcome(cancel, cwd, &["merge-tree", "--write-tree", reference, tip], &RunOptions::default()).await?;
        if !merged.success() {
            return Ok(false);
        }
        let spec = format!("{reference}^{{tree}}");
        let target = git.outcome(cancel, cwd, &["rev-parse", &spec], &RunOptions::read()).await?;
        Ok(target.success() && merged.stdout_text().lines().next().unwrap_or("").trim() == target.stdout_text().lines().next().unwrap_or("").trim())
    }

    pub(crate) fn identity_path(record: &WorktreeRecord) -> String {
        match record.extra.get("projectSubdir").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
            Some(sub) => format!("{sub}/{IDENTITY_FILE}"),
            None => IDENTITY_FILE.to_owned(),
        }
    }

    /// Uncommitted and untracked paths that are user work: not the session identity file and not
    /// an include copy.
    pub async fn dirty_paths(&self, record: &WorktreeRecord, cancel: &CancellationToken) -> Result<Vec<String>, ScmFailure> {
        let path = PathBuf::from(&record.path);
        if self.is_gone(&path) {
            return Ok(Vec::new());
        }
        let status = self.scm().git.read(cancel, &path, &["status", "--porcelain=v1", "-z", "--untracked-files=all"]).await?;
        let identity = Self::identity_path(record);
        let includes = self.include_roots(record);
        let mut paths: Vec<String> = parse_status_entries(&status)
            .into_iter()
            .map(|(_, path)| path)
            .filter(|path| *path != identity && !includes.iter().any(|root| covered_by(root, path)))
            .collect();
        paths.extend(self.modified_include_copies(record, cancel).await?);
        Ok(paths)
    }

    /// The checkout's own HEAD branch, read from the folder (a `git branch -m` or a switch
    /// inside it); a detached HEAD names the recorded branch.
    pub async fn checked_out_branch_of(&self, record: &WorktreeRecord, cancel: &CancellationToken) -> Result<Option<String>, ScmFailure> {
        if record.branch.is_none() || record.state != "ready" || record.extra.get("kind").is_some() {
            return Ok(record.branch.clone());
        }
        let path = PathBuf::from(&record.path);
        let lane = self.scm().lane;
        let probe = path.clone();
        let head = on_lane(lane, cancel, move || {
            let repo = gix::open(&probe).ok()?;
            let top = std::fs::canonicalize(repo.workdir()?).ok()?;
            let name = repo.head_name().ok()??;
            Some((top, name.shorten().to_string()))
        })
        .await?;
        let here = std::fs::canonicalize(&path).unwrap_or(path);
        Ok(match head {
            Some((top, branch)) if crate::locks::path_key(&top) == crate::locks::path_key(&here) => Some(branch),
            _ => record.branch.clone(),
        })
    }
}

/// Whether `path` is the include item `root` or inside it.
pub fn covered_by(root: &str, path: &str) -> bool {
    path == root || path.strip_prefix(root).is_some_and(|rest| rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coverage_is_by_path_component() {
        assert!(covered_by(".env", ".env"));
        assert!(covered_by("config", "config/a.json"));
        assert!(!covered_by("config", "config2/a.json"));
    }
}
