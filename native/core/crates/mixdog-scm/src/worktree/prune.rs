//! Freeing the room an idle worktree takes when a person cleans up: only its large ignored folders that
//! come back whole go, installed packages (their manifest and lockfile stand beside them, as
//! committed) and build caches that say what they are. An ignored folder of unknown content is the
//! user's. The next setup of the checkout installs the packages again.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::path::Path;
use std::path::PathBuf;

use mixdog_statefile::Last;
use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;
use crate::repo::on_lane;
use crate::worktree::dependencies::dependency_artefacts;
use crate::worktree::errors;
use crate::worktree::housekeeping::repo_cwd;
use crate::worktree::idle::Survey;
use crate::worktree::include;
use crate::worktree::manager::Worktrees;
use crate::worktree::measure::covered_by;
use crate::worktree::names;
use crate::worktree::no_index_refresh;
use crate::worktree::registry::STORE_DIR;
use crate::worktree::registry::WorktreeRecord;
use crate::worktree::removal::AutoOptions;
use crate::worktree::removal::FULL_STATUS;
use crate::worktree::removal::below;
use crate::worktree::removal::is_build_cache;
use crate::worktree::removal::split_status;
use crate::worktree::setup_claim::ask_reinstall;
use crate::worktree::setup_claim::session_root;
use crate::worktree::trash::into_trash;

/// A smaller folder is not worth another install.
const MIN_BYTES: u64 = 100_000_000;

/// An ignored folder that comes back whole.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Reproducible {
    /// Forward-slash, relative to the checkout.
    rel: String,
    /// An install brings it back, not the next build.
    installed: bool,
}

/// The packages of `folders`, as the setup names them: relative to the session's folder.
fn installs(record: &WorktreeRecord, folders: &[Reproducible]) -> Vec<String> {
    let (base, root) = (PathBuf::from(&record.path), session_root(record));
    folders
        .iter()
        .filter(|folder| folder.installed)
        .filter_map(|folder| below(&base, &folder.rel).strip_prefix(&root).ok().map(|rel| rel.to_string_lossy().replace('\\', "/")))
        .collect()
}

impl Worktrees {
    async fn reproducible_folders(&self, record: &WorktreeRecord, cancel: &CancellationToken) -> Result<Vec<Reproducible>, ScmFailure> {
        let path = PathBuf::from(&record.path);
        let options = no_index_refresh();
        let (status, artefacts, hidden) = tokio::try_join!(
            self.scm().git.text(cancel, &path, &FULL_STATUS, &options),
            dependency_artefacts(self.scm(), cancel, &path),
            self.hidden_edits(&path, cancel),
        )?;
        let (mut changed, ignored) = split_status(&status);
        changed.extend(hidden);
        let includes = self.include_roots(record);
        let (base, root) = (path.clone(), session_root(record));
        let named = on_lane(self.scm().lane, cancel, move || {
            let known = |entry: &String| {
                let rel = entry.strip_suffix('/')?;
                let folder = below(&base, rel);
                let meta = std::fs::symlink_metadata(&folder).ok()?;
                let included = includes.iter().any(|item| covered_by(item, rel) || covered_by(rel, item));
                if !meta.is_dir() || include::is_junction(&meta) || included {
                    return None;
                }
                if let Some(package) = artefacts.iter().find(|package| package.artefact == rel) {
                    let restorable =
                        package.sources.iter().all(|source| !changed.contains(source) && below(&base, source).is_file()) && folder.starts_with(&root);
                    return restorable.then(|| Reproducible { rel: rel.to_owned(), installed: true });
                }
                is_build_cache(&folder).then(|| Reproducible { rel: rel.to_owned(), installed: false })
            };
            ignored.iter().filter_map(known).collect::<Vec<_>>()
        })
        .await?;
        let mut found = Vec::new();
        for folder in named {
            // A file committed in spite of the ignore rule is the user's.
            let inside = self.scm().git.text(cancel, &path, &["ls-files", "-z", "--", &format!(":(literal){}", folder.rel)], &options).await?;
            if inside.is_empty() {
                found.push(folder);
            }
        }
        Ok(found)
    }

    /// The large reproducible folders of `checked`: none once anything in the checkout was written after `before`, or it holds a
    /// repository of its own or something that cannot be read.
    async fn large_unused(&self, checked: &WorktreeRecord, before: i64, cancel: &CancellationToken) -> Result<Vec<Reproducible>, ScmFailure> {
        let rests = |found: &Survey| found.newest <= before && found.nested.is_none() && found.unreadable.is_none();
        let mut large = Vec::new();
        for folder in self.reproducible_folders(checked, cancel).await? {
            let found = self.survey_folder(below(Path::new(&checked.path), &folder.rel), before, cancel).await?;
            if rests(&found) && found.bytes >= MIN_BYTES {
                large.push(folder);
            }
        }
        if !large.is_empty() && !rests(&self.survey_checkout(checked, before, cancel).await?) {
            large.clear();
        }
        Ok(large)
    }

    /// Deletes the reproducible folders of the worktree `checked` nothing used since the idle time of `options`, and names them: none
    /// when it is in use, was used, or holds something the checks cannot read.
    pub(crate) async fn prune_reproducible(
        &self,
        checked: &WorktreeRecord,
        options: &AutoOptions,
        cancel: &CancellationToken,
    ) -> Result<Vec<String>, ScmFailure> {
        let Some(idle) = &options.idle else { return Ok(Vec::new()) };
        if !Path::new(&checked.path).join(".git").exists() || self.sessions_used_since(checked, idle).await {
            return Ok(Vec::new());
        }
        // A copy of the data folder still names the checkouts of the first one: what is looked at below must be what goes.
        self.assert_managed_path(checked, cancel).await?;
        match self.assert_recovery_stores_clear(checked, cancel).await {
            Err(error) if error.code() == Some(errors::WORKTREE_FILE_RECOVERY) => return Ok(Vec::new()),
            other => other?,
        }
        let lease = self.read_owner_lease(checked, cancel).await?;
        let mut large = self.large_unused(checked, idle.before, cancel).await?;
        if large.is_empty() {
            return Ok(Vec::new());
        }
        let moved = {
            let opened = self.scm().open(&repo_cwd(checked), cancel).await?;
            let _lock = opened.lock_repository().await?;
            let Ok(mut hold) = self.take_folder(checked, lease.as_ref(), options, cancel).await? else { return Ok(Vec::new()) };
            let moved = async {
                let still = match mixdog_rt::time::timeout(options.final_check_timeout, self.large_unused(checked, idle.before, cancel)).await {
                    Ok(Ok(still)) => still,
                    Ok(Err(error)) if error.is_unanswered() => return Err(error),
                    _ => Vec::new(),
                };
                large.retain(|folder| still.contains(folder));
                self.take_reproducible(checked, large).await
            }
            .await;
            self.release_folder(hold.grant.take()).await;
            moved?
        };
        let mut freed = Vec::new();
        for (folder, trash) in moved {
            self.empty_trash(trash).await;
            freed.push(folder.rel);
        }
        self.sizes().forget(Path::new(&checked.path));
        Ok(freed)
    }

    /// Asks for the install first, then moves the folders away, so a stop in between never leaves a checkout without its
    /// packages and without the setup that brings them back. On a full volume the folders make the room to ask.
    async fn take_reproducible(&self, checked: &WorktreeRecord, folders: Vec<Reproducible>) -> Result<Vec<(Reproducible, PathBuf)>, ScmFailure> {
        let decided = CancellationToken::new();
        let asked = |folders: &[Reproducible]| {
            let mut record = checked.clone();
            let dirs = installs(checked, folders);
            if !dirs.is_empty() {
                ask_reinstall(&mut record, &dirs);
            }
            record
        };
        if folders.is_empty() {
            return Ok(Vec::new());
        }
        let told = match self.put_record(&decided, asked(&folders)).await {
            Err(error) if error.out_of_space() => false,
            written => written.map(|()| true)?,
        };
        let count = folders.len();
        let (data, id) = (self.data_dir().to_path_buf(), checked.id.clone());
        let base = names::managed_path(&data, Path::new(&checked.repo_common_dir), &checked.id);
        let store = names::managed_root(self.data_dir(), Path::new(&checked.repo_common_dir));
        let moved: Vec<(Reproducible, PathBuf)> = on_lane(self.scm().lane, &decided, move || {
            folders
                .into_iter()
                .filter_map(|folder| {
                    // Under the caller's hold, which found it unused, as it was judged, and made again by an install or a build.
                    let last = Last { unused: true, unchanged: true, allowed: true };
                    match into_trash(&data.join(STORE_DIR), &below(&base, &folder.rel), &store, &id, last) {
                        Ok(trash) => Some((folder, trash)),
                        Err(blocker) => {
                            tracing::info!("worktree cleanup: kept {} of {id}: {blocker}", folder.rel);
                            None
                        }
                    }
                })
                .collect()
        })
        .await?;
        if told && moved.len() == count {
            return Ok(moved);
        }
        if !told {
            for (_, trash) in &moved {
                self.empty_trash(trash.clone()).await;
            }
            let _ = self.deletions_end(&decided).await;
        }
        let gone: Vec<Reproducible> = moved.iter().map(|(folder, _)| folder.clone()).collect();
        if let Err(error) = self.put_record(&decided, asked(&gone)).await {
            if !told {
                return Err(error);
            }
            // Asked for one folder too many: its install finds it complete.
            tracing::warn!(id = %checked.id, "worktree cleanup: the packages to install again were not corrected: {error}");
        }
        Ok(moved)
    }
}
