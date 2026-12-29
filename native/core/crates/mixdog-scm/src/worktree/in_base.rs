//! Whether the uncommitted changes of a checkout are none: every changed or new file has, at its path, the very content some commit
//! of the base branch has already. Only the automatic cleanup asks; what a person is shown and asked counts them as changes.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::collections::HashSet;
use std::path::PathBuf;

use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;
use crate::error::answered;
use crate::git::RunOptions;
use crate::git::nul_records;
use crate::repo::on_lane;
use crate::worktree::manager::Worktrees;
use crate::worktree::merge::parse_status_entries;
use crate::worktree::registry::WorktreeRecord;
use crate::worktree::removal::below;

/// More changes than this, or larger ones in all, or content older than so many commits of the base branch, are not looked for.
const MOST_FILES: usize = 1000;
const MOST_BYTES: u64 = 64 * 1024 * 1024;
const MOST_COMMITS: &str = "--skip=20000";

/// Files as they are in a checkout, and the commit whose history was asked for them.
#[derive(Clone, PartialEq)]
pub(crate) struct Asked {
    base: String,
    /// By path, its object and whether it is executable.
    files: Vec<(String, String, bool)>,
}

/// Whether nothing but edits that are not staged and new files makes the `changed` files of `status` differ from HEAD.
pub(crate) fn only_unstaged(status: &str, changed: &[String]) -> bool {
    parse_status_entries(status).iter().all(|(code, path)| matches!(code.as_str(), "!!" | " M" | "??") || !changed.contains(path))
}

/// Of each file whether it is executable; `None` where one is no plain file (a link, a submodule, a repository) or they are too large.
fn plain_files(paths: &[PathBuf]) -> Option<Vec<bool>> {
    let mut bytes = 0;
    let files = paths.iter().map(|path| {
        mixdog_rt::job_progress();
        let meta = std::fs::symlink_metadata(path).ok().filter(std::fs::Metadata::is_file)?;
        bytes += meta.len();
        #[cfg(unix)]
        let executable = std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o100 != 0;
        #[cfg(not(unix))]
        let executable = false;
        (bytes <= MOST_BYTES).then_some(executable)
    });
    files.collect()
}

/// Every file the commits of `log` (`--raw -z`) have or had: path, object, and whether it is executable.
fn contents(log: &str) -> HashSet<(&str, &str, bool)> {
    let mut found = HashSet::new();
    let mut tokens = nul_records(log);
    while let Some(token) = tokens.next() {
        let Some(facts) = token.trim_start().strip_prefix(':') else { continue };
        let (facts, Some(path)) = (facts.split(' ').collect::<Vec<_>>(), tokens.next()) else { break };
        if let [before, after, old, new, _] = facts[..] {
            for (mode, object) in [(before, old), (after, new)] {
                if mode.starts_with("100") {
                    // Windows does not tell which files are executable.
                    found.insert((path, object, cfg!(unix) && mode == "100755"));
                }
            }
        }
    }
    found
}

impl Worktrees {
    /// Whether the base branch's history has all the `changed` files of the checkout as they are. No, too, where that cannot be told.
    pub(crate) async fn base_has(&self, record: &WorktreeRecord, changed: &[String], cancel: &CancellationToken) -> Result<bool, ScmFailure> {
        Ok(answered(self.look_in_base(record, changed, cancel).await)?.unwrap_or(false))
    }

    async fn look_in_base(&self, record: &WorktreeRecord, changed: &[String], cancel: &CancellationToken) -> Result<bool, ScmFailure> {
        let (git, path) = (&self.scm().git, PathBuf::from(&record.path));
        // git takes the paths by lines, one in quotes as an escaped one.
        let unnamed = |rel: &String| rel.starts_with('"') || rel.contains(['\n', '\r', '\u{fffd}']);
        if changed.len() > MOST_FILES || changed.iter().any(unnamed) {
            return Ok(false);
        }
        let Some(target) = &record.merge_target else { return Ok(false) };
        let Some(base) = self.branch_commit(&path, target, cancel).await? else { return Ok(false) };
        if self.has_stash(record, cancel).await? {
            return Ok(false);
        }
        let files: Vec<PathBuf> = changed.iter().map(|rel| below(&path, rel)).collect();
        let Some(executable) = on_lane(self.scm().lane, cancel, move || plain_files(&files)).await? else { return Ok(false) };
        let lines = |lines: &[String]| Some(lines.iter().flat_map(|line| [line.as_str(), "\n"]).collect::<String>().into_bytes());
        let hashed = git.text(cancel, &path, &["hash-object", "--stdin-paths"], &RunOptions { input: lines(changed), ..RunOptions::read() }).await?;
        let objects: Vec<String> = hashed.lines().map(str::to_owned).collect();
        if objects.len() != changed.len() {
            return Ok(false);
        }
        let files = changed.iter().cloned().zip(objects).zip(executable).map(|((rel, object), executable)| (rel, object, executable)).collect();
        let asked = Asked { base, files };
        if let Some(known) = self.looked().known_in_base(record, &asked) {
            return Ok(known);
        }
        let bound = git.text(cancel, &path, &["rev-list", "--max-count=1", MOST_COMMITS, &asked.base], &RunOptions::read()).await?;
        let mut input = vec![asked.base.clone()];
        input.extend(bound.lines().next().map(|bound| format!("^{bound}")));
        input.push("--".into());
        input.extend_from_slice(changed);
        // One walk for all the files, also through what a merge left behind.
        let args = [
            "-c",
            "log.follow=false",
            "--literal-pathspecs",
            "log",
            "--full-history",
            "-m",
            "--raw",
            "-z",
            "--no-abbrev",
            "--no-renames",
            "--no-color",
            "--no-show-signature",
            "--format=",
            "--stdin",
        ];
        let log = git.text(cancel, &path, &args, &RunOptions { input: lines(&input), ..RunOptions::read() }).await?;
        let has = contents(&log);
        let all = asked.files.iter().all(|(rel, object, executable)| has.contains(&(rel.as_str(), object.as_str(), *executable)));
        self.looked().found_in_base(record, asked, all);
        Ok(all)
    }

    /// Whether changes were stashed on the checkout's branch, the one it is on or the one it was made for. An error where it is on none.
    async fn has_stash(&self, record: &WorktreeRecord, cancel: &CancellationToken) -> Result<bool, ScmFailure> {
        let (git, path) = (&self.scm().git, PathBuf::from(&record.path));
        let stashes = git.read(cancel, &path, &["stash", "list", "--format=%gs"]).await?;
        if stashes.trim().is_empty() {
            return Ok(false);
        }
        let current = git.read(cancel, &path, &["symbolic-ref", "--short", "HEAD"]).await?;
        let branches: Vec<&str> = record.branch.as_deref().into_iter().chain([current.trim()]).collect();
        let on = |stash: &str| {
            let of = stash.strip_prefix("WIP on ").or_else(|| stash.strip_prefix("On "));
            of.is_none_or(|of| branches.iter().any(|branch| of.strip_prefix(branch).is_some_and(|rest| rest.starts_with(':'))))
        };
        Ok(stashes.lines().any(on))
    }
}
