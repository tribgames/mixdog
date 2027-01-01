//! The serialized moves of a Lead: enter a worktree, run in a branch's checkout, remove the retained worktree. Every step
//! pushes the exact undo of what it changed onto the transaction's journal.

use mixdog_protocol::RemovalRemnant;
use mixdog_scm::worktree::branches::CheckoutRequest;
use mixdog_workspace::pathguard;

use super::*;

impl Inner {
    /// Apply the new workspace: runtime cwd, record, worker lock, prompt context of the Lead
    /// and its idle workers, durable save. Journals the exact undo.
    async fn commit(
        self: &Arc<Self>,
        session: &str,
        previous: &Workspace,
        fields: Fields,
        journal: &mut Journal,
        moved: Option<Move>,
        cancel: &CancellationToken,
    ) -> Result<JsonValue, ScmFailure> {
        let next = Workspace {
            project_path: fields.project_path,
            repo_common_dir: fields.repo_common_dir,
            cwd: fields.cwd,
            worktree_id: fields.worktree_id,
            branch: fields.branch,
            base_commit: fields.base_commit,
            merge_target: fields.merge_target,
            revision: previous.next_revision(),
            state: TransitionState::Idle,
            tx_id: None,
        };
        let next = Workspace::from_value(&next.to_value())?;
        let checkout = self.of(&next.cwd, cancel).await?;
        self.gate.retain_admitted_turn_workspace(session, &next.cwd, checkout.as_ref())?;
        let prior_lock = self.gate.workspace_cwd_lock(&[session]);
        let applied = self
            .host
            .apply(
                session,
                WorkspaceChange { cwd: next.cwd.clone(), workspace: next.to_value(), moved: moved.clone(), desktop_session: None, project_move: None },
            )
            .await?;
        journal.push(applied);
        let (gate, id) = (self.gate.clone(), session.to_owned());
        journal.push(undo(async move {
            gate.set_workspace_cwd_lock(&id, prior_lock.as_deref());
            Ok(())
        }));
        self.retarget_workers(session, &next.cwd, &moved, journal).await?;
        self.gate.set_workspace_cwd_lock(session, next.is_bound().then_some(next.cwd.as_str()));
        Ok(json!({ "revision": next.revision, "workspace": next.to_value() }))
    }

    /// The Lead's workers move with it, so one that is sent a message later works in the new folder.
    async fn retarget_workers(self: &Arc<Self>, session: &str, cwd: &str, moved: &Option<Move>, journal: &mut Journal) -> Result<(), ScmFailure> {
        let workers: Vec<String> = self
            .host
            .live_sessions()
            .into_iter()
            .filter(|c| {
                !c.id.is_empty()
                    && c.id != session
                    && !c.closed
                    && c.owner.as_deref().is_some_and(mixdog_store::agent_mode::is_agent_owner_text)
                    && (c.owner_session_id.as_deref() == Some(session) || c.parent_session_id.as_deref() == Some(session))
                    && !c.cwd.as_deref().is_some_and(|worker_cwd| same_path(worker_cwd, cwd))
            })
            .map(|c| c.id)
            .collect();
        for worker in workers {
            journal.push(self.host.retarget_worker(&worker, cwd, moved.clone()).await?);
        }
        Ok(())
    }

    fn release_undo(self: &Arc<Self>, entry_id: &str, session: &str, forget_reference: bool) -> Undo {
        let (inner, entry, id) = (self.clone(), entry_id.to_owned(), session.to_owned());
        undo(async move { inner.ops.release(&entry, &id, forget_reference, &CancellationToken::new()).await })
    }

    fn claim_undo(self: &Arc<Self>, entry_id: &str, session: &str) -> Undo {
        let (inner, entry, id) = (self.clone(), entry_id.to_owned(), session.to_owned());
        undo(async move { inner.ops.claim(&entry, &id, &CancellationToken::new()).await.map(|_| ()) })
    }

    /// `changes` (a new worktree only): the project folder's uncommitted changes. `ask`
    /// refuses with WORKTREE_DIRTY_CHOICE while there are any, `leave` keeps them there;
    /// omitted, they are not examined (lazy provisioning).
    async fn enter_worktree(
        self: &Arc<Self>,
        session: &str,
        previous: &Workspace,
        name: Option<String>,
        options: &Options,
        transaction: (&str, &mut Journal),
        cancel: &CancellationToken,
    ) -> Result<JsonValue, ScmFailure> {
        let (tx_id, journal) = transaction;
        let project_path = previous.project_path.clone();
        let mut project = self.ops.inspect(&project_path, cancel).await?;
        // A new worktree starts at the project's branch and merges into it.
        if let Some(base) = &options.base {
            project.current_branch = Some(base.clone());
        }
        let entry = match self.ops.session_worktree(session, cancel).await? {
            Some(entry) => Some(entry),
            None => self.taken_worktree(session, &project, &project_path, cancel).await?,
        };
        let (entry, changes) = match entry {
            Some(entry) => {
                if !self.ops.exists(&entry.path, cancel).await? {
                    return Err(errors::missing(None, Some(entry.id.clone()), Some(entry.path.clone())));
                }
                if previous.is_bound() && previous.worktree_id.as_deref() == Some(entry.id.as_str()) {
                    return Ok(json!({ "revision": previous.revision, "workspace": previous.to_value() }));
                }
                assert_retained_fits(&entry, &project, &project_path)?;
                self.ops.claim(&entry.id, session, cancel).await?;
                journal.push(self.release_undo(&entry.id, session, false));
                (entry, None)
            }
            None => {
                if let Some(base) = &options.base {
                    self.ops.assert_branch(&project.project_path, base, false, cancel).await?;
                }
                let created = self.create_entry(session, &project, tx_id, name, options, cancel).await?;
                (created.record, created.changes)
            }
        };
        // Cancelled after the worktree exists: it stays retained (same txId on retry), the
        // session does not move.
        if cancel.is_cancelled() {
            return Err(ScmFailure::Cancelled);
        }
        let subdir = project_subdir_of(&text(&project.top_level), &text(&project.project_path));
        let cwd = checkout_folder(&entry.path, &subdir);
        if !self.ops.exists(&cwd, cancel).await? {
            self.ops.make_dir(&cwd, cancel).await?;
        }
        self.host.copy_project_identity(&project_path, &cwd).await?;
        let repo_common_dir = if entry.repo_common_dir.is_empty() { text(&project.common_dir) } else { entry.repo_common_dir.clone() };
        let moved = (!previous.is_bound()).then(|| Move { from: previous.cwd.clone(), changes: changes.map(|(mode, _)| mode.to_owned()) });
        let entered = self
            .commit(
                session,
                previous,
                Fields {
                    project_path,
                    repo_common_dir: Some(repo_common_dir),
                    cwd,
                    worktree_id: Some(entry.id.clone()),
                    branch: entry.branch.clone(),
                    base_commit: entry.base_commit.clone(),
                    merge_target: project.current_branch.clone(),
                },
                journal,
                moved,
                cancel,
            )
            .await?;
        let warnings = entry.extra.get("warnings").cloned().filter(JsonValue::is_array).unwrap_or_else(|| json!([]));
        let mut extra = vec![("warnings", warnings)];
        if let Some((mode, count)) = changes {
            extra.push(("changes", json!({ "mode": mode, "count": count })));
        }
        Ok(with_fields(entered, extra))
    }

    /// The session's worktree the idle cleanup took, made again. One that cannot be is given up: the session works
    /// elsewhere now and asked for a worktree, so it gets a new one. Not one whose work was saved with it: that is not passed over.
    async fn taken_worktree(
        &self,
        session: &str,
        project: &RepoFacts,
        project_path: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<WorktreeRecord>, ScmFailure> {
        let Some(retired) = self.ops.wt.retired_of_session(session, cancel).await? else { return Ok(None) };
        assert_retained_fits(&retired.record, project, project_path)?;
        match self.ops.wt.restore_session_worktree(&self.ops.owner(session), cancel).await {
            Err(failure) if failure.code() == Some(errors::WORKTREE_MISSING) && retired.saved.is_none() => {
                tracing::warn!(id = %retired.record.id, "the worktree cannot be made again, a new one is made: {failure}");
                self.ops.wt.forget_retired_of_session(session, false, cancel).await?;
                Ok(None)
            }
            restored => restored,
        }
    }

    /// A carry clears the project folder: it is held, and every session sharing it must be quiet (no
    /// turn, agents or background shells).
    async fn create_entry(
        self: &Arc<Self>,
        session: &str,
        project: &mixdog_scm::worktree::manager::RepoFacts,
        tx_id: &str,
        name: Option<String>,
        options: &Options,
        cancel: &CancellationToken,
    ) -> Result<super::worktree_ops::Created, ScmFailure> {
        let hint = name.or_else(|| options.name_hint.clone()).unwrap_or_default();
        let _held = if options.changes.as_deref() == Some("carry") {
            let folder = text(&project.top_level);
            let held = self.hold_project_folder(Some(session), &folder, true)?;
            self.assert_checkout_quiet(session, &folder).await?;
            Some(held)
        } else {
            None
        };
        self.ops.create_for_session(project, TxScope { session, tx_id }, &hint, options.changes.as_deref(), options.confirm_large, cancel).await
    }

    /// The checkout that holds `branch`, else the project folder switched to it (`create` makes it there) under the guards of any
    /// checkout there: no other session at work in the folder, no command in its background, no uncommitted changes. Never a worktree.
    /// The folder stays held until the transition ends, so that its undo can switch it back.
    async fn held_or_switched(
        self: &Arc<Self>,
        session: &str,
        previous: &Workspace,
        project: &mut RepoFacts,
        branch_choice: (&str, bool),
        journal: &mut Journal,
        cancel: &CancellationToken,
    ) -> Result<super::worktree_ops::Resolved, ScmFailure> {
        let (branch, create) = branch_choice;
        // A start that is made again after it had created the branch.
        let create = create && !(previous.revision > 0 && previous.branch.as_deref() == Some(branch));
        if !self.ops.wt.valid_branch_name(&project.project_path, branch, cancel).await? {
            return Err(plain("Invalid branch name."));
        }
        self.ops.assert_branch(&project.project_path, branch, create, cancel).await?;
        if let Some(held) = self.ops.checkout_of(project, branch, session, cancel).await? {
            return Ok(held);
        }
        let top = text(&project.top_level);
        let folder = self.hold_project_folder(Some(session), &top, true)?;
        self.check_folder_consumers_and_jobs(&[top], Some(session)).await?;
        *project = self.ops.inspect(&previous.project_path, cancel).await?;
        let checkout = |branch: Option<String>, create: bool, detach: Option<String>| CheckoutRequest {
            project_path: project.project_path.clone(),
            branch,
            create,
            remote: false,
            start_point: None,
            detach,
        };
        let there = checkout(Some(branch.to_owned()), create, None);
        let was = project.current_branch.clone();
        let back = checkout(was.clone(), false, was.is_none().then(|| project.head.clone()));
        let switched = self.ops.wt.checkout_project_branch(there, cancel).await?;
        if switched["changed"] == true {
            let (inner, made) = (self.clone(), create.then(|| branch.to_owned()));
            journal.push(undo(async move {
                let _folder = folder;
                let project = back.project_path.clone();
                inner.ops.wt.checkout_project_branch(back, &CancellationToken::new()).await?;
                if let Some(made) = made {
                    inner.ops.wt.scm().git.run(&CancellationToken::new(), &project, &["branch", "-d", &made]).await?;
                }
                Ok(())
            }));
        }
        project.current_branch = Some(branch.to_owned());
        Ok(super::worktree_ops::Resolved {
            path: text(&project.top_level),
            entry: None,
            created: false,
            reference_added: false,
            repo_common_dir: text(&project.common_dir),
        })
    }

    async fn enter_project_branch(
        self: &Arc<Self>,
        session: &str,
        previous: &Workspace,
        branch_choice: (&str, bool),
        options: &Options,
        transaction: (&str, &mut Journal),
        cancel: &CancellationToken,
    ) -> Result<JsonValue, ScmFailure> {
        let (tx_id, journal) = transaction;
        let (branch, create) = branch_choice;
        let project_path = previous.project_path.clone();
        self.restore_branch(&project_path, branch, cancel).await?;
        let mut project = self.ops.inspect(&project_path, cancel).await?;
        let resolved = if options.in_place.is_some() {
            self.held_or_switched(session, previous, &mut project, branch_choice, journal, cancel).await?
        } else {
            self.ops.resolve_branch(&project_path, branch, create, None, TxScope { session, tx_id }, options.confirm_large, cancel).await?
        };
        let entry = resolved.entry;
        if let Some(entry) = &entry {
            journal.push(self.release_undo(&entry.id, session, resolved.reference_added));
            assert_retained_fits(entry, &project, &project_path)?;
        }
        if cancel.is_cancelled() {
            return Err(ScmFailure::Cancelled);
        }
        let subdir = project_subdir_of(&text(&project.top_level), &text(&project.project_path));
        let mut cwd = checkout_folder(&resolved.path, &subdir);
        // The checkout's real path is the share's where the session works on a drive mapped to it.
        if pathguard::on_share(cwd.as_ref()) {
            let named = entry.as_ref().map_or(&project_path, |entry| &entry.path);
            cwd = if cwd == text(&project.project_path) { project_path.clone() } else { text(&pathguard::on_drive_of(named.as_ref(), cwd.as_ref())) };
        }
        if !self.ops.exists(&cwd, cancel).await? {
            return Err(errors::missing(None, None, Some(cwd)));
        }
        if let Some(first_turn) = &options.in_place {
            let held = self.gate.expect_turn(session, self.real(vec![cwd.clone()]).await?.remove(0))?;
            // Another task may have switched the checkout since it was found on the branch; from here on none does.
            if self.ops.inspect(&cwd, cancel).await?.current_branch.as_deref() != Some(branch) {
                return Err(folder_in_use(Vec::new()));
            }
            *first_turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(held);
        }
        if entry.is_some() {
            self.host.copy_project_identity(&project_path, &cwd).await?;
        }
        let result = self
            .commit(
                session,
                previous,
                Fields {
                    project_path,
                    repo_common_dir: Some(resolved.repo_common_dir),
                    cwd,
                    worktree_id: entry.as_ref().map(|e| e.id.clone()),
                    branch: Some(branch.to_owned()),
                    base_commit: entry.as_ref().and_then(|e| e.base_commit.clone()),
                    merge_target: project.current_branch.clone(),
                },
                journal,
                Some(Move { from: previous.cwd.clone(), changes: Some("left".into()) }),
                cancel,
            )
            .await?;
        if let Some(left) = previous.worktree_id.as_deref().filter(|id| Some(*id) != entry.as_ref().map(|e| e.id.as_str())) {
            journal.push(self.claim_undo(left, session));
            self.ops.release(left, session, true, cancel).await?;
        }
        Ok(result)
    }

    /// WORKTREE_REMOVAL_INCOMPLETE: the deletion started but something in the folder is still
    /// held. The session keeps the project folder (never a cwd that may be deleted) and a
    /// repeated removal resumes the deletion.
    fn incomplete(
        journal: &mut Journal,
        entry: &WorktreeRecord,
        revision: u64,
        retryable: bool,
        remaining: Vec<RemovalRemnant>,
        reason: Option<String>,
    ) -> ScmFailure {
        journal.clear();
        ScmFailure::coded(
            errors::WORKTREE_REMOVAL_INCOMPLETE,
            DomainErrorDetail::WorktreeRemovalIncomplete {
                entry_id: entry.id.clone(),
                path: entry.path.clone(),
                retryable,
                remaining,
                reason,
                revision: Some(revision),
            },
        )
    }

    /// Validate the removal first (a dirty or unmerged worktree without `force` refuses with
    /// the session untouched, as does one somebody else works in), then return the session to its project folder, release the live
    /// lease and remove. A removal that still fails puts the session back exactly.
    async fn remove_retained(
        self: &Arc<Self>,
        session: &str,
        previous: &Workspace,
        force: bool,
        by_user: bool,
        journal: &mut Journal,
        cancel: &CancellationToken,
    ) -> Result<JsonValue, ScmFailure> {
        let entry = if previous.is_bound() {
            self.ops.worktree_containing(&previous.cwd, cancel).await?
        } else if same_path(&previous.cwd, &previous.project_path) {
            self.ops.session_worktree(session, cancel).await?
        } else {
            None
        };
        let mut retired = false;
        let _unused = match &entry {
            Some(entry) => {
                self.ops.assert_removable(&entry.id, force, session, cancel).await?;
                Some(self.take_unused(std::path::Path::new(&entry.path), Some(session), true, by_user).await?)
            }
            None => {
                if let Some(taken) = self.ops.wt.retired_of_session(session, cancel).await? {
                    Worktrees::assert_given_up(&taken, force)?;
                    retired = true;
                }
                None
            }
        };
        let mut result = json!({ "revision": previous.revision, "workspace": previous.to_value() });
        if previous.is_bound() {
            let project = self.ops.inspect(&previous.project_path, cancel).await?;
            result = self
                .commit(
                    session,
                    previous,
                    Fields {
                        project_path: previous.project_path.clone(),
                        repo_common_dir: Some(text(&project.common_dir)),
                        cwd: previous.project_path.clone(),
                        worktree_id: None,
                        branch: project.current_branch.clone(),
                        base_commit: None,
                        merge_target: None,
                    },
                    journal,
                    None,
                    cancel,
                )
                .await?;
            if let Some(entry) = &entry {
                self.ops.release(&entry.id, session, false, cancel).await?;
                journal.push(self.claim_undo(&entry.id, session));
            }
        }
        let Some(entry) = entry else {
            let taken = self.ops.wt.forget_retired_of_session(session, false, cancel).await?;
            if retired && !taken {
                // Made again meanwhile: an ordinary worktree, which nobody was asked about.
                return Err(folder_in_use(Vec::new()));
            }
            return Ok(with_fields(result, vec![("removed", if taken { json!({ "removed": true }) } else { JsonValue::Null })]));
        };
        let revision = result["revision"].as_u64().unwrap_or(previous.revision);
        self.delete_worktree(session, (&entry, force), revision, result, journal, cancel).await
    }

    /// The deletion itself, and what its outcome means for the journal: a refusal before anything was
    /// deleted puts the session back; a deletion that may have started leaves it in the project folder.
    async fn delete_worktree(
        self: &Arc<Self>,
        session: &str,
        removal: (&WorktreeRecord, bool),
        revision: u64,
        result: JsonValue,
        journal: &mut Journal,
        cancel: &CancellationToken,
    ) -> Result<JsonValue, ScmFailure> {
        let (entry, force) = removal;
        #[cfg(any(test, feature = "test-support"))]
        if let Some(hook) = self.before_remove.lock().unwrap().take() {
            hook();
        }
        match self.ops.wt.remove(&entry.id, force, Some(session), cancel).await {
            Ok(removed) if removed["removed"] == true => Ok(with_fields(result, vec![("removed", removed)])),
            Ok(partly) => {
                // What the deletion left (`remaining`, `retryable`) is the caller's to retry or report.
                let remaining = serde_json::from_value(partly["remaining"].clone()).unwrap_or_default();
                Err(Self::incomplete(journal, entry, revision, partly["retryable"] != false, remaining, None))
            }
            Err(ScmFailure::Coded { code: errors::WORKTREE_REMOVAL_INCOMPLETE, detail: Some(detail), .. }) => {
                let (retryable, remaining, reason) = match *detail {
                    DomainErrorDetail::WorktreeRemovalIncomplete { retryable, remaining, reason, .. } => (retryable, remaining, reason),
                    _ => (true, Vec::new(), None),
                };
                Err(Self::incomplete(journal, entry, revision, retryable, remaining, reason))
            }
            Err(error) => {
                // Refused before anything was deleted: the journal puts the session back. Once
                // the checkout may be (partly) gone, the session stays in the project folder
                // and the removal is reported incomplete.
                if self.removal_left_it_intact(session, entry).await? {
                    return Err(error);
                }
                Err(Self::incomplete(journal, entry, revision, true, Vec::new(), Some(failure_message(&error))))
            }
        }
    }

    /// Whether a removal that failed left the worktree untouched. It runs under a token of its
    /// own: the operation's token may be the cancellation that arrived after Git deleted the folder.
    pub(super) async fn removal_left_it_intact(&self, session: &str, entry: &WorktreeRecord) -> Result<bool, ScmFailure> {
        let recovery = CancellationToken::new();
        let now = self.ops.session_worktree(session, &recovery).await.ok().flatten().or_else(|| Some(entry.clone()));
        match &now {
            Some(now) => Ok(now.id == entry.id && now.state == "ready" && self.ops.exists(&entry.path, &recovery).await?),
            None => Ok(false),
        }
    }

    /// The one entry of every transition: admitted against turns and other workspace changes,
    /// the Lead checked idle, the steps journaled.
    async fn transition(self: &Arc<Self>, session: &str, target: Target, options: Options, cancel: &CancellationToken) -> Result<JsonValue, ScmFailure> {
        if cancel.is_cancelled() {
            return Err(ScmFailure::Cancelled);
        }
        let previous = self.workspace(session)?;
        assert_revision(previous.revision, options.expected_revision)?;
        let tx_id = match mixdog_js::js_trim(&options.tx_id) {
            "" => new_tx_id(),
            given => given.to_owned(),
        };
        let leave = self.gate.begin_transition(session, &tx_id)?;
        let stored = self.host.session(session).and_then(|view| view.workspace);
        let state = match target {
            Target::Worktree { .. } => TransitionState::Provisioning,
            Target::Branch { .. } | Target::Project { .. } => TransitionState::Switching,
            Target::Remove { .. } => TransitionState::Removing,
        };
        let marker = previous.in_transition(state, &tx_id).to_value();
        self.host.set_workspace(session, Some(marker.clone()));
        let mut journal = Journal::default();
        let outcome = async {
            self.assert_lead_idle(session, options.own_turn).await?;
            match &target {
                Target::Worktree { name } => self.enter_worktree(session, &previous, name.clone(), &options, (&tx_id, &mut journal), cancel).await,
                Target::Branch { branch, create } => {
                    self.enter_project_branch(session, &previous, (branch, *create), &options, (&tx_id, &mut journal), cancel).await
                }
                Target::Remove { force, by_user } => self.remove_retained(session, &previous, *force, *by_user, &mut journal, cancel).await,
                Target::Project { cwd, desktop_session, pending } => {
                    let branch = self.project_folder_branch(session, &previous.project_path, cancel).await?;
                    self.enter_project_branch(session, &previous, (&branch, false), &options, (&tx_id, &mut journal), cancel).await?;
                    #[cfg(any(test, feature = "test-support"))]
                    if let Some(failure) = self.fail_project_switch.lock().unwrap().take() {
                        return Err(failure);
                    }
                    let stored = super::worktree_project::Stored { desktop_session: desktop_session.clone(), project_move: Some(pending.clone()) };
                    self.switch_project(session, cwd, stored, false, &mut journal, cancel).await.map(JsonValue::String)
                }
            }
        }
        .await;
        if outcome.is_err() {
            // Whatever already moved (cwd, record, prompts, worker roots, lease) goes back
            // exactly; the previous workspace stays authoritative.
            journal.undo_all().await;
        }
        if self.host.session(session).and_then(|view| view.workspace).as_ref() == Some(&marker) {
            self.host.set_workspace(session, stored);
        }
        drop(leave);
        // The settled workspace reaches the session's clients before the transition answers (Node's next status pass).
        let live = self.live_workspace(session).await;
        self.host.publish_workspace(session, live).await;
        outcome
    }

    pub(super) async fn remove_worktree(
        self: &Arc<Self>,
        session: &str,
        force: bool,
        expected_revision: Option<u64>,
        own_turn: bool,
        by_user: bool,
        cancel: &CancellationToken,
    ) -> Result<JsonValue, ScmFailure> {
        self.transition(session, Target::Remove { force, by_user }, Options { expected_revision, own_turn, ..Options::default() }, cancel).await
    }

    /// `runTransition`: a branch or retained-worktree entry from a request.
    pub(super) async fn run_branch(
        self: &Arc<Self>,
        session: &str,
        branch: &str,
        create: bool,
        options: Options,
        cancel: &CancellationToken,
    ) -> Result<JsonValue, ScmFailure> {
        let branch = mixdog_js::js_trim(branch);
        if branch.is_empty() {
            return Err(plain("workspace target branch must be a non-empty string."));
        }
        self.transition(session, Target::Branch { branch: branch.to_owned(), create }, options, cancel).await
    }

    pub(super) async fn run_project_move(self: &Arc<Self>, session: &str, target: Target, cancel: &CancellationToken) -> Result<JsonValue, ScmFailure> {
        self.transition(session, target, Options::default(), cancel).await
    }

    pub(super) async fn run_worktree(
        self: &Arc<Self>,
        session: &str,
        name: Option<String>,
        options: Options,
        cancel: &CancellationToken,
    ) -> Result<JsonValue, ScmFailure> {
        self.transition(session, Target::Worktree { name }, options, cancel).await
    }
}
