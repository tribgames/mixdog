//! What the cleanup's earlier looks at a worktree found, so an hourly pass asks git and the files again only where something could
//! have changed since. It decides what is looked at, never what goes: only an answer that keeps a worktree is remembered, a
//! removal looks for itself.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;

use mixdog_core_api::domain::repo::ObjectId;
use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;
use crate::repo::discover;
use crate::repo::on_lane;
use crate::repo::resolve_refs;
use crate::worktree::manager::Worktrees;
use crate::worktree::measure::GONE;
use crate::worktree::measure::covered_by;
use crate::worktree::measure::stamp_of;
use crate::worktree::registry::WorktreeRecord;
use crate::worktree::removal::Local;
use crate::worktree::removal::below;

/// Work of more files and folders than this is looked for again.
const MOST_FILES: usize = 1000;
/// Nothing tells of a build or an install somebody ran in a terminal of their own: a search that found nothing stands this long.
const REST_MS: i64 = 24 * 60 * 60_000;

/// What a look at a worktree depends on besides its files, read without running git.
#[derive(Clone, PartialEq)]
pub(crate) struct Mark {
    record: WorktreeRecord,
    head: Vec<u8>,
    /// The commits of HEAD and of the merge target.
    commits: Vec<Option<ObjectId>>,
    index: String,
    exclude: String,
}

impl Mark {
    fn read(record: WorktreeRecord) -> Option<Self> {
        let repo = discover(Path::new(&record.path)).ok()?;
        let mut refs = vec!["HEAD^{commit}".to_owned()];
        refs.extend(record.merge_target.iter().map(|target| format!("refs/heads/{target}^{{commit}}")));
        let commits = resolve_refs(&repo, &refs).ok()?;
        commits.first()?.as_ref()?;
        Some(Self {
            head: std::fs::read(repo.git_dir.join("HEAD")).ok()?,
            index: stamp_of(&repo.git_dir.join("index"), true)?,
            exclude: stamp_of(&repo.common_dir.join("info").join("exclude"), true)?,
            commits,
            record,
        })
    }

    /// Whether the same commits are asked about: what decides if they are merged.
    fn same_commits(&self, other: &Self) -> bool {
        self.record == other.record && self.head == other.head && self.commits == other.commits
    }
}

/// The work a look found.
#[derive(Clone)]
struct Work {
    mark: Mark,
    dirty: u64,
    unmerged: u64,
    /// Its files and folders as they were: the worktree holds work as long as none of them changed.
    files: Vec<(PathBuf, String)>,
}

impl Work {
    fn stands(&self) -> bool {
        let Some(now) = Mark::read(self.mark.record.clone()) else { return false };
        if self.unmerged > 0 {
            return self.mark.same_commits(&now);
        }
        self.mark == now && !self.files.is_empty() && self.files.iter().all(|(path, stamp)| stamp_of(path, true).as_ref() == Some(stamp))
    }
}

/// A look for reproducible folders that found none to take.
struct Rest {
    mark: Mark,
    used_at: i64,
    /// Only an idle time that reaches this far could find one.
    until: i64,
    found_at: i64,
}

#[derive(Default)]
struct Known {
    created_at: i64,
    work: Option<Work>,
    /// A write some look found: the last use is no earlier.
    used_at: i64,
    rest: Option<Rest>,
}

/// By worktree id, for this process.
#[derive(Default)]
pub(crate) struct Looked(std::sync::Mutex<HashMap<String, Known>>);

impl Looked {
    fn with<R>(&self, record: &WorktreeRecord, act: impl FnOnce(&mut Known) -> R) -> R {
        let mut known = self.0.lock().expect("looked worktrees");
        let entry = known.entry(record.id.clone()).or_default();
        if entry.created_at != record.created_at {
            *entry = Known { created_at: record.created_at, ..Known::default() };
        }
        act(entry)
    }

    pub(crate) fn keep_only(&self, records: &[WorktreeRecord]) {
        self.0.lock().expect("looked worktrees").retain(|id, _| records.iter().any(|record| record.id == *id));
    }

    pub(crate) fn used_at(&self, record: &WorktreeRecord) -> i64 {
        self.with(record, |known| known.used_at)
    }

    /// A look found no work, and a write at `used_at`.
    pub(crate) fn found_no_work(&self, record: &WorktreeRecord, used_at: i64) {
        self.with(record, |known| {
            known.work = None;
            known.used_at = known.used_at.max(used_at);
        });
    }

    /// Whether a look for reproducible folders at `before` could find no more than the last one did.
    pub(crate) fn rests(&self, record: &WorktreeRecord, mark: Option<&Mark>, used_at: i64, before: i64, now: i64) -> bool {
        self.with(record, |known| {
            known
                .rest
                .as_ref()
                .is_some_and(|rest| Some(&rest.mark) == mark && rest.used_at == used_at && before < rest.until && (0..REST_MS).contains(&(now - rest.found_at)))
        })
    }

    pub(crate) fn found_rest(&self, record: &WorktreeRecord, mark: Option<Mark>, used_at: i64, until: i64, found_at: i64) {
        self.with(record, |known| known.rest = mark.map(|mark| Rest { mark, used_at, until, found_at }));
    }
}

/// What stands at `at` as it is, with what a folder holds; `None` when that cannot be told.
fn as_it_is(at: &Path, folder: bool) -> Option<(String, Vec<PathBuf>)> {
    let meta = std::fs::symlink_metadata(at).ok()?;
    let stamp = stamp_of(at, true).filter(|stamp| stamp != GONE)?;
    if !meta.is_dir() {
        return Some((stamp, Vec::new()));
    }
    // The changes of a submodule are not told by its files.
    let held = folder.then(|| std::fs::read_dir(at))?.ok()?;
    Some((stamp, held.take(MOST_FILES + 1).map(|entry| entry.map(|entry| entry.path())).collect::<std::io::Result<_>>().ok()?))
}

/// Adds what the entry `rel` of the work is, a folder with all below it, to `files`; `false` when that is too much. An entry that
/// cannot be told is passed over: the others are work without it.
fn add_entry(base: &Path, rel: &str, folder: bool, files: &mut Vec<(PathBuf, String)>) -> bool {
    let before = files.len();
    let mut due = vec![below(base, rel)];
    while let Some(at) = due.pop() {
        mixdog_rt::job_progress();
        let Some((stamp, mut held)) = as_it_is(&at, folder) else {
            files.truncate(before);
            return true;
        };
        files.push((at, stamp));
        due.append(&mut held);
        if files.len() + due.len() > MOST_FILES {
            return false;
        }
    }
    true
}

impl Worktrees {
    /// What a look at `record` depends on as it is now; `None` when that cannot be told.
    pub(crate) async fn mark(&self, record: &WorktreeRecord, cancel: &CancellationToken) -> Result<Option<Mark>, ScmFailure> {
        let record = record.clone();
        on_lane(self.scm().lane, cancel, move || Mark::read(record)).await
    }

    /// Remembers the work a look found that began at `mark`, or a repository of its own at `nested`.
    pub(crate) async fn remember_work(
        &self,
        mark: Mark,
        (dirty, unmerged): (u64, u64),
        local: Local,
        nested: Option<String>,
        cancel: &CancellationToken,
    ) -> Result<(), ScmFailure> {
        // Whether a copy of a local file is work depends on the project's own file too.
        let includes = self.include_roots(&mark.record);
        let work = on_lane(self.scm().lane, cancel, move || {
            let base = PathBuf::from(&mark.record.path);
            let base = std::fs::canonicalize(&base).unwrap_or(base);
            let own = |rel: &str| !rel.contains('\u{fffd}') && !includes.iter().any(|root| covered_by(root, rel.trim_end_matches('/')));
            let entries = local.dirty.iter().map(|rel| (rel, rel.ends_with('/'))).chain(local.ignored.iter().map(|rel| (rel, true)));
            let mut files = Vec::new();
            let whole = unmerged > 0 || entries.filter(|(rel, _)| own(rel)).all(|(rel, folder)| add_entry(&base, rel, folder, &mut files));
            let nested = nested.map(|rel| below(&base, &rel).join(".git"));
            files.extend(nested.and_then(|at| stamp_of(&at, true).filter(|stamp| stamp != GONE).map(|stamp| (at, stamp))));
            Work { mark, dirty, unmerged, files: if whole { files } else { Vec::new() } }
        })
        .await?;
        let record = work.mark.record.clone();
        self.looked().with(&record, |known| known.work = Some(work).filter(|work| work.unmerged > 0 || !work.files.is_empty()));
        Ok(())
    }

    /// The dirty and unmerged counts of those of `records` whose remembered work still stands, by their place.
    pub(crate) async fn work_that_stands(&self, records: &[WorktreeRecord], cancel: &CancellationToken) -> Result<Vec<(usize, u64, u64)>, ScmFailure> {
        let found: Vec<(usize, Work)> =
            records.iter().enumerate().filter_map(|(at, record)| self.looked().with(record, |known| known.work.clone()).map(|work| (at, work))).collect();
        let found: Vec<(usize, Work)> = found.into_iter().filter(|(at, work)| work.mark.record == records[*at]).collect();
        if found.is_empty() {
            return Ok(Vec::new());
        }
        on_lane(self.scm().lane, cancel, move || {
            let standing = |(at, work): &(usize, Work)| {
                mixdog_rt::job_progress();
                work.stands().then_some((*at, work.dirty, work.unmerged))
            };
            found.iter().filter_map(standing).collect()
        })
        .await
    }
}
