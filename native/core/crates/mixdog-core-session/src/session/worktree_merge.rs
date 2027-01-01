//! Merging the Lead's retained worktree (or the linked checkout it works in) into the project
//! folder's branch, the cleanup of the merged worktree, and the session admission of folder
//! changes ([`FolderAdmission`]).

use std::collections::BTreeMap;

use super::*;

/// Admits a folder-changing action (merge, folder cleanup, branch deletion): refuses while a
/// session or worker runs in an affected folder, or a background command does; `removing` as
/// every removal does ([`Inner::take_unused`]). Then holds the folders (Mixdog checkouts only; an
/// external checkout is only checked) so new Mixdog work there waits until the admission drops.
pub(super) struct Admission {
    pub inner: Arc<Inner>,
    /// The session acting on its own checkout, whose own turn and workers its caller checked.
    pub actor: Option<String>,
    /// Also install folder and activity holds on external linked checkouts (used by explicit
    /// per-project shadow snapshot cleanup).
    pub hold_external: bool,
    /// The user asked for it in the app ([`Inner::take_unused`]).
    pub by_user: bool,
}

impl Inner {
    /// A checkout or merge in the shared checkout `folder` refuses while another session (not
    /// this Lead's own workers) works there, then holds the folder.
    pub(super) fn hold_project_folder(self: &Arc<Self>, actor: Option<&str>, folder: &str, hold: bool) -> Result<worktree_gate::FolderGuard, ScmFailure> {
        let users: Vec<String> = self
            .host
            .live_sessions()
            .into_iter()
            .filter(|c| {
                !c.id.is_empty()
                    && Some(c.id.as_str()) != actor
                    && !c.closed
                    && actor.is_none_or(|a| c.owner_session_id.as_deref() != Some(a) && c.parent_session_id.as_deref() != Some(a))
                    && c.cwd.as_deref().is_some_and(|cwd| is_within(folder, cwd))
                    && c.active
            })
            .map(|c| c.id)
            .collect();
        if !users.is_empty() {
            return Err(folder_in_use(users));
        }
        self.gate.hold_checkout_folder(actor.unwrap_or(""), folder, hold)
    }

    /// Before a carry clears the shared checkout `folder` (held by the caller): `folder-shell-jobs`
    /// while any other session working in it, idle or not, owns a running background shell.
    pub(super) async fn assert_checkout_quiet(&self, session: &str, folder: &str) -> Result<(), ScmFailure> {
        let sharing: Vec<String> = self
            .host
            .live_sessions()
            .into_iter()
            .filter(|c| !c.id.is_empty() && c.id != session && !c.closed && c.cwd.as_deref().is_some_and(|cwd| is_within(folder, cwd)))
            .map(|c| c.id)
            .collect();
        if !sharing.is_empty() && self.host.shell_job_count(&sharing).await > 0 {
            return Err(errors::busy(RefusalReason::FolderShellJobs));
        }
        Ok(())
    }

    /// The stored and the live sessions that have their place in one of `folders`; a closed sub-agent only while a turn still
    /// runs in it.
    async fn sessions_in(&self, folders: &[String]) -> Result<Vec<LiveSession>, ScmFailure> {
        let live = self.host.live_sessions();
        let mut consumers: BTreeMap<String, LiveSession> = self.host.stored_consumers().await?.into_iter().map(|s| (s.id.clone(), s)).collect();
        for session in live.into_iter().filter(|s| !s.closed) {
            consumers.insert(session.id.clone(), session);
        }
        let uses = |s: &LiveSession| (s.active || !s.owner_closed) && s.cwd.as_deref().is_some_and(|cwd| folders.iter().any(|f| is_within(f, cwd)));
        Ok(consumers.into_values().filter(uses).collect())
    }

    /// Refuses while another session than `actor` and its workers, or a background command, works in one of `wanted`.
    pub(super) async fn check_folder_consumers_and_jobs(&self, wanted: &[String], actor: Option<&str>) -> Result<(), ScmFailure> {
        let affected = self.sessions_in(wanted).await?;
        let blocking: Vec<String> = affected
            .iter()
            .filter(|s| s.active && !actor.is_some_and(|a| s.id == a || s.owner_session_id.as_deref() == Some(a) || s.parent_session_id.as_deref() == Some(a)))
            .map(|s| s.id.clone())
            .collect();
        if !blocking.is_empty() {
            return Err(folder_in_use(blocking));
        }
        if self.job_in(wanted).await? {
            return Err(errors::busy(RefusalReason::FolderShellJobs));
        }
        let ids: Vec<String> = affected.into_iter().map(|s| s.id).collect();
        if self.host.shell_job_count(&ids).await > 0 {
            return Err(errors::busy(RefusalReason::FolderShellJobs));
        }
        Ok(())
    }

    /// Read-only probe matching [`Admission::admit`] without installing any mutating folder hold.
    pub(super) async fn is_folder_busy(&self, folder: &str) -> Result<bool, ScmFailure> {
        if self.gate.is_checkout_busy(folder) {
            return Ok(true);
        }
        match self.check_folder_consumers_and_jobs(&[folder.to_owned()], None).await {
            Ok(()) => Ok(false),
            Err(failure) if failure.code() == Some(errors::WORKTREE_BUSY_JOBS) => Ok(true),
            Err(other) => Err(other),
        }
    }
}

#[async_trait]
impl FolderAdmission for Admission {
    async fn admit(&self, folders: &[PathBuf], removing: bool) -> Result<Admitted, ScmFailure> {
        let inner = &self.inner;
        let actor = self.actor.as_deref();
        let cancel = CancellationToken::new();
        let mut wanted: Vec<String> = folders.iter().map(|f| text(f)).collect();
        wanted.sort();
        wanted.dedup();
        let mut holds: Vec<Box<dyn Send>> = Vec::new();
        if removing {
            for folder in &wanted {
                holds.push(inner.take_unused(std::path::Path::new(folder), actor, false, self.by_user).await?);
            }
            let retained_session_ids = inner.sessions_in(&wanted).await?.into_iter().map(|session| session.id).collect();
            return Ok(Admitted { retained_session_ids, hold: Some(Box::new(holds)) });
        }
        let mut checkouts = Vec::new();
        for folder in &wanted {
            let checkout = inner.of(folder, &cancel).await?;
            let should_hold = self.hold_external || !checkout.as_ref().is_some_and(|c| c.external);
            holds.push(Box::new(inner.hold_project_folder(actor, folder, should_hold)?));
            let mut checkout =
                checkout.ok_or_else(|| errors::coded_text(errors::WORKTREE_UNSUPPORTED_REPO, "This repository does not support managed worktrees."))?;
            if self.hold_external {
                checkout.external = false;
            }
            checkouts.push((folder.clone(), checkout));
        }
        holds.push(Box::new(inner.gate.hold_activity(&checkouts, actor)?));
        inner.check_folder_consumers_and_jobs(&wanted, actor).await?;
        Ok(Admitted { retained_session_ids: Vec::new(), hold: Some(Box::new(holds)) })
    }
}

impl Inner {
    /// The merge itself. The retained worktree must belong to this session's Project (same
    /// repository and Project folder — a Project switch may have left it behind); its branch,
    /// or the branch of the linked checkout the session works in, is merged into the project
    /// folder through the shared guarded path, both folders validated and held.
    async fn merge_retained(
        self: &Arc<Self>,
        session: &str,
        target: Option<&str>,
        own_turn: bool,
        expected_revision: Option<u64>,
        cancel: &CancellationToken,
    ) -> Result<JsonValue, ScmFailure> {
        let workspace = self.workspace(session)?;
        assert_revision(workspace.revision, expected_revision)?;
        let _leave = self.gate.begin_transition(session, &format!("merge:{}", new_tx_id()))?;
        self.assert_lead_idle(session, own_turn).await?;
        let project = self.ops.inspect(&workspace.project_path, cancel).await?;
        let branch = if workspace.worktree_id.is_none() && !same_path(&workspace.cwd, &workspace.project_path) {
            let source = self.ops.inspect(&workspace.cwd, cancel).await?;
            if !same_path(&text(&source.common_dir), &text(&project.common_dir)) {
                return Err(errors::project_mismatch(String::new(), workspace.cwd.clone(), workspace.project_path.clone()));
            }
            source.current_branch
        } else {
            let entry = match workspace.worktree_id {
                Some(_) => self.ops.worktree_containing(&workspace.cwd, cancel).await?,
                None => self.ops.session_worktree(session, cancel).await?,
            };
            // The branch is what a merge needs: a checkout the idle cleanup took is not made again for it.
            let entry = match entry {
                Some(entry) => Some(entry),
                None => {
                    let retired = self.ops.wt.retired_of_session(session, cancel).await?;
                    // As a checkout that stands refuses it: the branch has not what was saved of it.
                    if let Some(saved) = retired.as_ref().and_then(|retired| retired.saved.as_ref()).filter(|saved| saved.dirty > 0) {
                        return Err(errors::merge_source_dirty("", saved.dirty));
                    }
                    retired.map(|retired| retired.record)
                }
            };
            let entry = entry.ok_or_else(|| errors::missing(None, None, None))?;
            assert_retained_fits(&entry, &project, &workspace.project_path)?;
            if !same_path(&entry.project_path, &workspace.project_path) {
                return Err(errors::project_mismatch(entry.id.clone(), entry.project_path.clone(), workspace.project_path.clone()));
            }
            entry.branch
        };
        let branch = branch.ok_or_else(|| errors::missing(None, None, None))?;
        let admission = Admission { inner: self.clone(), actor: Some(session.to_owned()), hold_external: false, by_user: false };
        self.ops.wt.merge_confirmed_target(std::path::Path::new(&workspace.project_path), &branch, target, &admission, cancel).await
    }

    /// Merge the retained worktree into the project folder's checked-out branch, with the
    /// optional cleanup of the merged worktree.
    pub(super) async fn merge_workspace(
        self: &Arc<Self>,
        session: &str,
        input: MergeWorkspace,
        own_turn: bool,
        by_user: bool,
        cancel: &CancellationToken,
    ) -> Result<JsonValue, ScmFailure> {
        if !input.confirmed {
            let mut failure = errors::confirm_required();
            if let ScmFailure::Coded { message, .. } = &mut failure {
                *message = Some("mergeWorkspace requires confirmed: true.".into());
            }
            return Err(failure);
        }
        self.hosted(session)?;
        let merged = self.merge_retained(session, input.target.as_deref(), own_turn, input.expected_revision, cancel).await?;
        if !input.cleanup || merged["merged"] != true {
            return Ok(merged);
        }
        self.merged_with_cleanup_notice(session, merged, own_turn, by_user, cancel).await
    }

    async fn merged_with_cleanup_notice(
        self: &Arc<Self>,
        session: &str,
        merged: JsonValue,
        own_turn: bool,
        by_user: bool,
        cancel: &CancellationToken,
    ) -> Result<JsonValue, ScmFailure> {
        if !self.ops.settings.worktree_settings().await.auto_cleanup {
            return Ok(with_fields(
                merged,
                vec![("cleanup", json!({ "removed": false, "reason": "auto-cleanup-off", "message": "Auto cleanup is off; the worktree is kept." }))],
            ));
        }
        match self.cleanup_merged(session, own_turn, by_user, cancel).await {
            Ok(removed) => Ok(with_fields(
                merged,
                vec![("cleanup", removed["removed"].clone()), ("revision", removed["revision"].clone()), ("workspace", removed["workspace"].clone())],
            )),
            Err(error) => {
                let workspace = self.workspace(session)?;
                let code = error.code();
                let mut cleanup = json!({
                    "removed": false,
                    "reason": code.unwrap_or("WORKTREE_CLEANUP_FAILED"),
                    "message": failure_message(&error),
                });
                if let Some(code) = code {
                    cleanup["code"] = json!(code);
                }
                Ok(with_fields(merged, vec![("cleanup", cleanup), ("revision", json!(workspace.revision)), ("workspace", workspace.to_value())]))
            }
        }
    }

    async fn cleanup_merged(self: &Arc<Self>, session: &str, own_turn: bool, by_user: bool, cancel: &CancellationToken) -> Result<JsonValue, ScmFailure> {
        if self.workspace(session)?.is_bound() {
            return Err(folder_in_use(vec![session.to_owned()]));
        }
        self.remove_worktree(session, false, None, own_turn, by_user, cancel).await
    }

    /// Remove managed worktree `entry` this session owns but does not work in now, without
    /// entering it first: whoever works in the folder still refuses, as do dirty or unmerged work
    /// without `force` and other sessions' references.
    pub(super) async fn remove_owned(
        self: &Arc<Self>,
        session: &str,
        entry_id: &str,
        force: bool,
        cancel: &CancellationToken,
    ) -> Result<JsonValue, ScmFailure> {
        let is_snapshot = |record: &WorktreeRecord| record.extra.get("kind").and_then(JsonValue::as_str) == Some("snapshot");
        let record = self.ops.records(cancel).await?.into_iter().find(|record| record.id == entry_id && !is_snapshot(record));
        let WorktreeRecord { path, owner_session_id: owner, .. } = record.ok_or_else(|| errors::missing(Some(entry_id.to_owned()), None, None))?;
        if owner.as_deref() != Some(session) {
            return Err(errors::belongs_to_another(owner.into_iter().collect()));
        }
        if self.workspace(session)?.worktree_id.as_deref() == Some(entry_id) {
            return Err(errors::busy_with("folder-in-use", Some(vec![session.to_owned()]), None, None));
        }
        let admission = Admission { inner: self.clone(), actor: Some(session.to_owned()), hold_external: false, by_user: false };
        let _admitted = admission.admit(&[PathBuf::from(&path)], true).await?;
        let removed = self.ops.wt.remove(entry_id, force, Some(session), cancel).await?;
        Ok(json!({ "removed": removed, "entryId": entry_id, "path": path }))
    }

    /// Remove managed worktree `row` whose owner is gone, on an explicit request.
    pub(super) async fn remove_orphan(self: &Arc<Self>, row: &JsonValue, force: bool, cancel: &CancellationToken) -> Result<JsonValue, ScmFailure> {
        let id = row["id"].as_str().unwrap_or_default().to_owned();
        let path = row["path"].as_str().unwrap_or_default().to_owned();
        let admission = Admission { inner: self.clone(), actor: None, hold_external: false, by_user: false };
        let _admitted = admission.admit(&[PathBuf::from(&path)], true).await?;
        // The scope is read again under the admission (`removeOrphanWorktree`): an owner that came back
        // or a session the store still keeps refuses.
        let removed = self.ops.wt.remove_orphaned(&id, force, &(self.live)(), &self.sessions, false, cancel).await?;
        Ok(json!({ "removed": removed, "entryId": id, "path": path }))
    }

    /// Every managed branch worktree with who retains it: the workspace API's own
    /// `listWorktrees()` (`worktree-maintenance.mjs`: no details, snapshots left out), over the
    /// stored and live sessions as they are now.
    pub(super) async fn list_rows(&self, cancel: &CancellationToken) -> Result<Vec<JsonValue>, ScmFailure> {
        let now = mixdog_rt::wall_clock!().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        let rows = self.ops.wt.list_with_retention(&self.sessions, &(self.live)(), false, now, cancel).await?;
        Ok(mixdog_scm::worktree::listing::without_snapshots(rows))
    }

    /// The worktree matching `predicate` whose owner is gone or gave it up: no owner lane can remove it.
    pub(super) async fn orphan(&self, cancel: &CancellationToken, predicate: impl Fn(&JsonValue) -> bool) -> Result<Option<JsonValue>, ScmFailure> {
        let rows = self.ops.wt.list_managed(&(self.live)(), &self.sessions.stored_session_ids().await?, false, false, cancel).await?;
        let rows = mixdog_scm::worktree::listing::without_snapshots(rows);
        Ok(rows.into_iter().find(|row| predicate(row) && row["ownerLive"] == false && row["removable"] == true))
    }
}
