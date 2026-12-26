//! Making a checkout again that the idle cleanup took from a conversation that goes on: at the same
//! path, from the branch the cleanup left, with the local files, links and dependency setup a new
//! worktree starts with. Anything that would make it another checkout than the one removed (the
//! branch gone or moved, the repository missing, something else at the path) refuses with
//! `WORKTREE_MISSING`; the conversation is never moved to another folder.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;

use mixdog_protocol::DomainErrorDetail;
use mixdog_workspace::pathguard::canonical_path;
use mixdog_workspace::pathguard::is_within;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::error::ScmFailure;
use crate::repo::on_lane;
use crate::worktree::errors;
use crate::worktree::housekeeping::repo_cwd;
use crate::worktree::include;
use crate::worktree::include::IncludeItem;
use crate::worktree::maintenance::CleanupOptions;
use crate::worktree::manager::Worktrees;
use crate::worktree::names;
use crate::worktree::now_ms;
use crate::worktree::ownership::Owner;
use crate::worktree::ownership::pid_alive_or_unknown;
use crate::worktree::path_lock::PathLock;
use crate::worktree::registry::Retired;
use crate::worktree::registry::RetiredLink;
use crate::worktree::registry::STORE_DIR;
use crate::worktree::registry::WorktreeRecord;
use crate::worktree::removal::below;
use crate::worktree::settings::WorktreeSettings;
use crate::worktree::setup_claim::ask_reinstall;
use crate::worktree::setup_claim::session_root;

/// What a turn finds at its working folder.
#[derive(Clone, Debug, PartialEq)]
pub enum Checkout {
    /// No managed worktree's folder, or one whose state is not the turn's to judge.
    Unmanaged,
    Ready,
    /// It was gone and has been made again.
    Restored(Box<WorktreeRecord>),
}

fn gone(record: &WorktreeRecord, why: String) -> ScmFailure {
    let detail = DomainErrorDetail::WorktreeMissing { entry_id: Some(record.id.clone()), worktree_id: None, path: Some(record.path.clone()) };
    ScmFailure::coded_with_message(errors::WORKTREE_MISSING, detail, why)
}

/// Whether `path` is `folder` or inside it, either spelled through a link.
fn lies_in(folder: &Path, path: &Path) -> bool {
    is_within(folder, path) || is_within(&canonical_path(folder), &canonical_path(path))
}

/// Links again what the checkout linked itself; one that cannot be made is only reported.
fn relink(base: &Path, links: &[RetiredLink]) -> Vec<String> {
    let mut failed = Vec::new();
    for link in links {
        let path = below(base, &link.rel);
        if std::fs::symlink_metadata(&path).is_ok() {
            continue;
        }
        let parent = path.parent().unwrap_or(base);
        let full = parent.join(&link.target);
        let kind = if full.is_file() { "file" } else { "directory" };
        // A junction names a full path only.
        let target = if cfg!(windows) { full } else { PathBuf::from(&link.target) };
        if let Err(error) = std::fs::create_dir_all(parent).and_then(|()| include::make_link(kind, &target, &path)) {
            failed.push(format!("{} ({error})", link.rel));
        }
    }
    failed
}

impl Worktrees {
    /// The checkout a turn of `owner` is about to run in, at `cwd`: ready, or made again when the idle cleanup took it.
    /// `WORKTREE_MISSING` when a managed folder is gone and cannot come back as it was. The caller keeps cleanups of this
    /// process out of the folder; the owner's lease, written here, keeps those of another out.
    pub async fn checkout_for_turn(&self, cwd: &Path, owner: &Owner, cancel: &CancellationToken) -> Result<Checkout, ScmFailure> {
        let (store, wanted) = (self.data_dir().join(STORE_DIR), cwd.to_path_buf());
        if !on_lane(self.scm().lane, cancel, move || lies_in(&store, &wanted)).await? {
            return Ok(Checkout::Unmanaged);
        }
        if let Some(record) = self.record_containing(cwd, cancel).await? {
            let mut current = record;
            if Self::is_automatic(&current) {
                let opened = self.scm().open(&repo_cwd(&current), cancel).await?;
                let _lock = opened.lock_repository().await?;
                if let Some(read) = self.record(cancel, &current.id).await? {
                    current = read;
                }
                if Self::is_automatic(&current) && self.settle_automatic(&mut current, cancel).await?.is_none() {
                    return Err(errors::busy_with("folder-in-use", None, Some(current.id), None));
                }
            }
            if Path::new(&current.path).exists() {
                if current.state == "ready" && current.owner_session_id.as_deref() == Some(owner.session_id.as_str()) {
                    self.hold_lease(&current, owner, cancel).await?;
                }
                // Asked again: another process may have taken it before the lease stood.
                if Path::new(&current.path).exists() {
                    return Ok(if current.state == "ready" { Checkout::Ready } else { Checkout::Unmanaged });
                }
            }
        }
        if let Some(entry) = self.retired_containing(cwd, &owner.session_id, cancel).await? {
            return Ok(Checkout::Restored(Box::new(self.restore(entry, owner, cancel).await?)));
        }
        if cwd.exists() {
            return Ok(Checkout::Unmanaged);
        }
        Err(match self.record_containing(cwd, cancel).await? {
            // The session's own folder inside a checkout that stands is the session layer's to judge.
            Some(record) if Path::new(&record.path).exists() => return Ok(Checkout::Ready),
            Some(record) => gone(&record, "The worktree's folder was deleted outside Mixdog.".into()),
            None => errors::missing(None, None, Some(cwd.to_string_lossy().into_owned())),
        })
    }

    /// Makes the retired worktree of the owner's session again, if it has one.
    pub async fn restore_session_worktree(&self, owner: &Owner, cancel: &CancellationToken) -> Result<Option<WorktreeRecord>, ScmFailure> {
        match self.retired_of_session(&owner.session_id, cancel).await? {
            Some(entry) => self.restore(entry, owner, cancel).await.map(Some),
            None => Ok(None),
        }
    }

    /// The worktree the idle cleanup last took from the session.
    pub async fn retired_of_session(&self, session_id: &str, cancel: &CancellationToken) -> Result<Option<Retired>, ScmFailure> {
        let all = self.with_registry(cancel, |registry| registry.retired()).await?;
        Ok(all.into_iter().filter(|entry| entry.record.owner_session_id.as_deref() == Some(session_id)).max_by_key(|entry| entry.retired_at))
    }

    async fn record_containing(&self, cwd: &Path, cancel: &CancellationToken) -> Result<Option<WorktreeRecord>, ScmFailure> {
        let wanted = cwd.to_path_buf();
        self.with_registry(cancel, move |registry| Ok(registry.read()?.into_values().find(|record| lies_in(Path::new(&record.path), &wanted)))).await
    }

    /// The retired worktree `cwd` lay in: the session's own before another's.
    async fn retired_containing(&self, cwd: &Path, session_id: &str, cancel: &CancellationToken) -> Result<Option<Retired>, ScmFailure> {
        let (wanted, session) = (cwd.to_path_buf(), session_id.to_owned());
        self.with_registry(cancel, move |registry| {
            let found: Vec<Retired> = registry.retired()?.into_iter().filter(|entry| lies_in(Path::new(&entry.record.path), &wanted)).collect();
            let own = found.iter().rposition(|entry| entry.record.owner_session_id.as_deref() == Some(session.as_str()));
            let at = own.or(found.len().checked_sub(1));
            Ok(at.and_then(|at| found.into_iter().nth(at)))
        })
        .await
    }

    /// Writes the owner's lease when no live runtime holds one, under the lock another core's removal takes first.
    async fn hold_lease(&self, record: &WorktreeRecord, owner: &Owner, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let held = |lease: Option<crate::worktree::ownership::Lease>| lease.is_some_and(|lease| pid_alive_or_unknown(lease.owner.pid));
        if owner.runtime_token.trim().is_empty() || held(self.read_owner_lease(record, cancel).await?) {
            return Ok(());
        }
        let _path = PathLock::acquire(self.scm().lane, Path::new(&record.path), cancel).await?;
        if Path::new(&record.path).exists() && !held(self.read_owner_lease(record, cancel).await?) {
            self.write_owner_lease(record, owner, cancel).await?;
        }
        Ok(())
    }

    async fn restore(&self, entry: Retired, owner: &Owner, cancel: &CancellationToken) -> Result<WorktreeRecord, ScmFailure> {
        let record = &entry.record;
        if !Path::new(&record.repo_common_dir).exists() {
            return Err(gone(record, "The worktree's repository no longer exists.".into()));
        }
        let (_, top_level, _, repo) = match self.open_checkout_repo(Path::new(&record.project_path), cancel).await {
            Ok(opened) => opened,
            Err(ScmFailure::Cancelled) => return Err(ScmFailure::Cancelled),
            Err(error) => {
                return Err(gone(record, format!("The worktree's project folder cannot be opened: {}", crate::worktree::reconcile::describe(&error))));
            }
        };
        let _lock = repo.lock_repository().await?;
        let _path = PathLock::acquire(self.scm().lane, Path::new(&record.path), cancel).await?;
        // Read again under the locks: another turn or core may have made it meanwhile.
        let (id, session) = (record.id.clone(), record.owner_session_id.clone());
        let (standing, entry) = self
            .with_registry(cancel, move |registry| {
                let entry = registry.retired()?.into_iter().find(|entry| entry.record.id == id && entry.record.owner_session_id == session);
                Ok((registry.get(&id)?, entry))
            })
            .await?;
        let Some(entry) = entry else {
            return standing.filter(|record| record.state == "ready").ok_or_else(|| gone(record, "The worktree no longer exists.".into()));
        };
        let stands = Path::new(&entry.record.path).exists();
        if stands && let Some(done) = standing.as_ref().filter(|now| now.state == "ready" && now.owner_session_id == entry.record.owner_session_id) {
            // An earlier attempt stopped after its last step but one.
            let (id, session) = (done.id.clone(), done.owner_session_id.clone());
            self.with_registry(cancel, move |registry| registry.forget_retired(&id, session.as_deref())).await?;
            return Ok(done.clone());
        }
        let interrupted = entry.restoring && standing.as_ref().is_none_or(|now| now.state == "creating" || now.state == "recovery");
        if !interrupted && (standing.is_some() || stands) {
            return Err(gone(&entry.record, "Something else is at the worktree's folder.".into()));
        }
        if interrupted {
            self.discard_attempt(&entry).await?;
        }
        self.assert_branch_as_left(&entry, cancel).await?;
        let settings = self.current_settings().await;
        let entries = self.read_include_entries(&top_level, cancel).await?;
        let env_files = self.untracked_env_files(&top_level, cancel).await?;
        let plan = self.plan_includes(&top_level, &entries, env_files, cancel).await?;
        let root = names::managed_root(self.data_dir(), Path::new(&entry.record.repo_common_dir));
        self.assert_checkout_fits(&top_level, &entry.head, plan.copy_bytes, &root, settings.size_warn_bytes, true, cancel).await?;
        // From here an attempt is made whole or taken back: a turn stopped meanwhile leaves neither half.
        let whole = CancellationToken::new();
        self.mark_restoring(&entry, true).await?;
        match self.make_again(&entry, &top_level, &plan, &root, owner, &whole).await {
            Ok(record) => {
                repo.touched();
                self.sizes().forget(Path::new(&record.path));
                Ok(record)
            }
            Err(failure) => {
                if let Err(error) = self.discard_attempt(&entry).await {
                    tracing::warn!(id = %entry.record.id, "a failed worktree restore was not taken back: {error}");
                } else {
                    self.mark_restoring(&entry, false).await?;
                }
                Err(failure)
            }
        }
    }

    async fn mark_restoring(&self, entry: &Retired, restoring: bool) -> Result<(), ScmFailure> {
        let marked = Retired { restoring, ..entry.clone() };
        self.with_registry(&CancellationToken::new(), move |registry| registry.put_retired(marked)).await
    }

    /// The branch still stands where the cleanup left it, checked out nowhere else.
    async fn assert_branch_as_left(&self, entry: &Retired, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let cwd = repo_cwd(&entry.record);
        let branch = &entry.branch;
        match self.branch_commit(&cwd, branch, cancel).await? {
            None => return Err(gone(&entry.record, format!("The worktree's branch {branch} no longer exists."))),
            Some(tip) if tip != entry.head => return Err(gone(&entry.record, format!("The worktree's branch {branch} was moved to another commit."))),
            Some(_) => {}
        }
        let elsewhere = self.list_git_worktrees(&cwd, cancel).await?.into_iter().find(|row| row.branch.as_deref() == Some(branch) && !row.prunable);
        match elsewhere {
            Some(row) => Err(gone(&entry.record, format!("The worktree's branch {branch} is checked out at {}.", row.path))),
            None => Ok(()),
        }
    }

    /// Deletes what an attempt that did not finish left: its checkout (no turn ever ran in it), registration and record.
    async fn discard_attempt(&self, entry: &Retired) -> Result<(), ScmFailure> {
        let whole = CancellationToken::new();
        let folder = PathBuf::from(&entry.record.path);
        let cleared = on_lane(self.scm().lane, &whole, move || crate::worktree::trash::remove_tree(&folder)).await?;
        if let Some(blocker) = cleared.blocker() {
            return Err(gone(&entry.record, format!("An unfinished checkout is in the worktree's folder: {blocker}.")));
        }
        self.prune_registration(&entry.record, true, &whole).await?;
        let id = entry.record.id.clone();
        self.with_registry(&whole, move |registry| registry.delete(&id)).await
    }

    async fn make_again(
        &self,
        entry: &Retired,
        top_level: &Path,
        plan: &include::IncludePlan,
        root: &Path,
        owner: &Owner,
        cancel: &CancellationToken,
    ) -> Result<WorktreeRecord, ScmFailure> {
        let path = PathBuf::from(&entry.record.path);
        // An interruption leaves a creation; a rollback of it, this version's or an earlier one's, must not take the branch.
        let mut making = entry.record.clone();
        making.state = "creating".into();
        making.extra.insert("existingBranch".into(), json!(true));
        making.extra.insert("resources".into(), json!({ "worktree": "pending", "lock": null, "owner": null, "includes": [] }));
        self.put_record(cancel, making.clone()).await?;
        let parent = root.to_path_buf();
        on_lane(self.scm().lane, cancel, move || std::fs::create_dir_all(parent)).await??;
        // A registration whose folder is gone would still claim the path.
        self.prune_registration(&entry.record, true, cancel).await?;
        self.scm().git.run(cancel, top_level, &["worktree", "add", &entry.record.path, &entry.branch]).await?;
        if self.checkout_head_commit(&entry.record, cancel).await?.as_deref() != Some(entry.head.as_str()) {
            return Err(gone(&entry.record, format!("The worktree's branch {} was moved to another commit.", entry.branch)));
        }
        let reason = format!("mixdog session={}", entry.record.owner_session_id.as_deref().unwrap_or("undefined"));
        self.scm().git.run(cancel, top_level, &["worktree", "lock", "--reason", &reason, &entry.record.path]).await?;
        let mut skipped = plan.warnings.clone();
        if !plan.items.is_empty() {
            skipped.extend(self.apply_includes_recorded(&mut making, plan, &path, cancel).await?);
        }
        let ledger = self.link_again(entry, include::ledger_of(&making), cancel).await?;

        let mut record = entry.record.clone();
        let made = |mode: &str| ledger.iter().filter(|item| item.status == "created" && item.mode == mode).map(|item| item.rel.clone()).collect::<Vec<_>>();
        let prepared = json!({ "root": top_level.to_string_lossy(), "copied": made("copy"), "linked": made("link"), "skipped": skipped });
        record.state = "ready".into();
        record.extra.insert("resources".into(), json!({ "worktree": "created", "lock": "created", "owner": "created", "includes": ledger }));
        record.extra.insert("setup".into(), json!({ "pending": true, "prepared": prepared }));
        ask_reinstall(&mut record, &entry.installed);
        record.extra.insert("disposable".into(), json!(false));
        record.extra.shift_remove("disposableReason");
        record.extra.insert("restoredAt".into(), json!(now_ms()));
        if !owner.runtime_token.trim().is_empty() && record.owner_session_id.as_deref() == Some(owner.session_id.as_str()) {
            self.write_owner_lease(&record, owner, cancel).await?;
        }
        let kept = record.clone();
        self.with_registry(cancel, move |registry| registry.unretire(kept)).await?;
        Ok(record)
    }

    /// The links the checkout held besides the includes, and the session's folder in it; the ledger of all of them.
    async fn link_again(&self, entry: &Retired, mut ledger: Vec<IncludeItem>, cancel: &CancellationToken) -> Result<Vec<IncludeItem>, ScmFailure> {
        let recorded: Vec<IncludeItem> = include::ledger_of(&entry.record)
            .into_iter()
            .filter(|item| item.mode == "link" && item.status == "created" && !item.dependency && !ledger.iter().any(|made| made.rel == item.rel))
            .collect();
        let (base, folder, links, id) = (PathBuf::from(&entry.record.path), session_root(&entry.record), entry.links.clone(), entry.record.id.clone());
        let relinked = on_lane(self.scm().lane, cancel, move || {
            std::fs::create_dir_all(&folder)?;
            let failed = include::restore_include_links(&recorded).into_iter().map(|(path, error)| format!("{path} ({error})"));
            for link in failed.chain(relink(&base, &links)) {
                tracing::warn!("worktree {id}: a link was not made again: {link}");
            }
            Ok::<_, std::io::Error>(recorded.into_iter().filter(|item| std::fs::symlink_metadata(&item.path).is_ok()).collect::<Vec<_>>())
        })
        .await??;
        ledger.extend(relinked);
        Ok(ledger)
    }

    // ----- conversations that ended ------------------------------------------------------

    /// Drops what the idle cleanup kept for conversations the store no longer holds.
    pub(crate) async fn forget_retired_of_deleted(
        &self,
        retained: &HashSet<String>,
        options: &CleanupOptions,
        settings: &WorktreeSettings,
        cancel: &CancellationToken,
    ) -> Result<(), ScmFailure> {
        for entry in self.with_registry(cancel, |registry| registry.retired()).await? {
            if entry.record.owner_session_id.as_ref().is_some_and(|id| retained.contains(id) || options.live.contains(id)) {
                continue;
            }
            self.forget_retired(&entry, settings.auto_cleanup && settings.delete_branch, cancel).await?;
        }
        Ok(())
    }

    /// The conversation was deleted, or its worktree given up: its checkout is not made again.
    pub async fn forget_retired_of_session(&self, session_id: &str, delete_branch: bool, cancel: &CancellationToken) -> Result<bool, ScmFailure> {
        let mut found = false;
        while let Some(entry) = self.retired_of_session(session_id, cancel).await? {
            self.forget_retired(&entry, delete_branch, cancel).await?;
            found = true;
        }
        Ok(found)
    }

    async fn forget_retired(&self, entry: &Retired, delete_branch: bool, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let record = &entry.record;
        let created = record.extra.get("existingBranch").and_then(Value::as_bool) == Some(false);
        if delete_branch
            && created
            && let Some(branch) = &record.branch
            && let Ok(opened) = self.scm().open(&repo_cwd(record), cancel).await
        {
            let _lock = opened.lock_repository().await?;
            // As an automatic removal does: only a branch measured as merged goes.
            let mut measured = record.clone();
            measured.extra.insert("deleting".into(), json!({ "automatic": true }));
            match self.delete_created_branch(&measured, branch, cancel).await {
                Err(ScmFailure::Cancelled) => return Err(ScmFailure::Cancelled),
                Err(error) => tracing::warn!(id = %record.id, "worktree cleanup: the branch {branch} was kept: {error}"),
                Ok(fate) => tracing::info!(id = %record.id, deleted = fate.deleted, "worktree cleanup: the conversation of a removed worktree is gone"),
            }
        }
        for (name, error) in self.run_root_cleanups(record, |cleanup| cleanup.only_when_given_up()).await {
            tracing::warn!(id = %record.id, "worktree cleanup {name}: {error}");
        }
        let (id, session) = (record.id.clone(), record.owner_session_id.clone());
        self.with_registry(cancel, move |registry| registry.forget_retired(&id, session.as_deref())).await
    }
}
