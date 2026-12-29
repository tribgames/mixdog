//! Which ignored files of a checkout are nowhere else: all the project's own checkout does not have, with the same bytes at the same
//! path. An ignore rule, a folder's name or what a build script says tell nothing of a file: notes and databases are ignored like any
//! build output.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::path::Path;
use std::path::PathBuf;

use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;
use crate::repo::on_lane;
use crate::worktree::include::is_junction;
use crate::worktree::include::same_bytes;
use crate::worktree::manager::Worktrees;
use crate::worktree::measure::GONE;
use crate::worktree::measure::stamp_of;
use crate::worktree::registry::WorktreeRecord;
use crate::worktree::removal::below;

/// Files and folders with the stamps they had.
pub(crate) type Stamps = Vec<(PathBuf, String)>;

/// A comparison of a checkout with the project. What is beyond `entries` and `bytes` counts as nowhere else.
struct Comparison {
    checkout: PathBuf,
    /// Files are only read where their times do not tell.
    listed: bool,
    entries: usize,
    bytes: u64,
    /// All it looked at, as it was before; `None` where that cannot be told.
    seen: Vec<(PathBuf, Option<String>)>,
}

impl Comparison {
    fn see(&mut self, path: &Path) -> Option<String> {
        let stamp = stamp_of(path, true);
        self.seen.push((path.to_path_buf(), stamp.clone()));
        stamp
    }

    /// Whether the project has every file of `copy` at `source`. A link and an empty folder hold nothing.
    fn project_has(&mut self, source: &Path, copy: &Path) -> bool {
        mixdog_rt::job_progress();
        self.see(copy);
        let Ok(here) = std::fs::symlink_metadata(copy) else { return false };
        if self.entries == 0 {
            return false;
        }
        self.entries -= 1;
        if here.file_type().is_symlink() {
            return true;
        }
        if here.is_dir() {
            let Ok(rows) = std::fs::read_dir(copy) else { return false };
            return !is_junction(&here) && rows.into_iter().all(|row| row.is_ok_and(|row| self.project_has(&source.join(row.file_name()), &row.path())));
        }
        if self.see(source).is_none_or(|stamp| stamp == GONE) {
            return false;
        }
        // What the project only links to in this checkout goes with it.
        let Some(there) = std::fs::canonicalize(source).ok().filter(|source| !source.starts_with(&self.checkout)) else { return false };
        self.see(&there);
        let Ok(meta) = std::fs::metadata(&there) else { return false };
        if !here.is_file() || !meta.is_file() || meta.len() != here.len() || self.bytes < here.len() {
            return false;
        }
        self.bytes -= here.len();
        let as_old = || meta.modified().ok().is_some_and(|at| here.modified().ok() == Some(at));
        self.listed && as_old() || same_bytes(&there, copy).unwrap_or(false)
    }
}

/// Those of the ignored `entries` of the checkout `base` that `project` does not have, and what the first of them was told by.
fn only_here(base: &Path, project: &Path, entries: Vec<String>, listed: bool) -> (Vec<String>, Stamps) {
    let checkout = std::fs::canonicalize(base).unwrap_or_else(|_| base.to_path_buf());
    let mut comparison = Comparison { checkout, listed, entries: 1000, bytes: 64 * 1024 * 1024, seen: Vec::new() };
    let (mut only, mut told_by) = (Vec::new(), Vec::new());
    for entry in entries {
        if comparison.project_has(&below(project, &entry), &below(base, &entry)) {
            continue;
        }
        if only.is_empty() {
            told_by = std::mem::take(&mut comparison.seen);
        }
        only.push(entry);
    }
    let told_by = told_by.into_iter().map(|(path, stamp)| Some((path, stamp?))).collect::<Option<_>>();
    (only, told_by.unwrap_or_default())
}

impl Worktrees {
    /// Those of the ignored `entries` no install restores that exist only in this checkout, and the stamps of what that was told by: as
    /// long as these are the same, one of them does.
    pub(crate) async fn only_here(
        &self,
        record: &WorktreeRecord,
        entries: Vec<String>,
        listed: bool,
        cancel: &CancellationToken,
    ) -> Result<(Vec<String>, Stamps), ScmFailure> {
        if entries.is_empty() {
            return Ok((entries, Vec::new()));
        }
        let project = match self.open_checkout_repo(Path::new(&record.project_path), cancel).await {
            Ok((_, top_level, ..)) => top_level,
            Err(error) if error.is_unanswered() => return Err(error),
            Err(_) => return Ok((entries, Vec::new())),
        };
        let base = PathBuf::from(&record.path);
        on_lane(self.scm().lane, cancel, move || only_here(&base, &project, entries, listed)).await
    }
}
