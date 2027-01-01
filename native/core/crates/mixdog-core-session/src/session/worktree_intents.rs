//! The pending worktree intent of a Lead (Node `worktree-intents.mjs`): armed at creation (the
//! New task default or an explicit choice) or by `requestWorktree`, and provisioned at the
//! start of the next turn (or at once, for a New Task's first send); plus `selectBranch`.

use mixdog_scm::worktree::archive::ARCHIVE_REFS;
use mixdog_scm::worktree::restore;

use super::*;

/// The refusal of a turn whose worktree is gone: Node's gate throws its own text here, not the code's default. Where its work was
/// saved it also tells why it did not come back and where that work is.
fn recovery_refusal(missing: ScmFailure) -> ScmFailure {
    let saved = missing.message().filter(|why| why.contains(ARCHIVE_REFS)).map(|why| format!("{RECOVERY_TURN_REFUSAL} {why}"));
    match missing.detail().cloned() {
        Some(detail) if let Some(text) = saved => ScmFailure::coded_with_message(errors::WORKTREE_MISSING, detail, text),
        Some(detail) => ScmFailure::coded_with_message(errors::WORKTREE_MISSING, detail, RECOVERY_TURN_REFUSAL),
        None => missing,
    }
}

impl Inner {
    /// The pending intent that applies to `session`'s next turn, if any.
    async fn intent_for(&self, session: &str, view: &SessionView) -> Result<Option<Intent>, ScmFailure> {
        let Some(intent) = self.intent(session) else { return Ok(None) };
        if is_bound(&read_session_workspace(view.workspace.as_ref())) {
            self.set_intent(session, None);
            return Ok(None);
        }
        // A creation-time intent belongs to a new task: never to a resumed conversation.
        Ok((intent.armed || !self.host.has_conversation(session).await?).then_some(intent))
    }

    /// Create and enter the worktree `intent` asks for now: its txId is fixed on first use
    /// (`submission_id`, else a fresh one) so a retry reuses the same worktree, and the prompt
    /// text names an unnamed one. A settled intent is consumed.
    async fn provision_intent(
        self: &Arc<Self>,
        session: &str,
        mut intent: Intent,
        submission_id: &str,
        prompt: &str,
        mut options: Options,
        cancel: &CancellationToken,
    ) -> Result<JsonValue, ScmFailure> {
        let tx_id = intent.tx_id.clone().filter(|t| !t.is_empty()).unwrap_or_else(|| tx_or_new(submission_id));
        intent.tx_id = Some(tx_id.clone());
        self.set_intent(session, Some(intent.clone()));
        options.tx_id = tx_id;
        options.name_hint = Some(names::slug_from_prompt(prompt));
        let result = self.run_worktree(session, intent.name.clone(), options, cancel).await?;
        self.set_intent(session, None);
        Ok(result)
    }

    /// Gives the session root `folder` of a worktree made again its project's identity.
    pub(super) async fn identify_restored(&self, record: &WorktreeRecord, folder: &str) {
        if let Err(error) = self.host.copy_project_identity(&record.project_path, folder).await {
            tracing::warn!(id = %record.id, "the restored worktree has no project identity: {error}");
        }
    }

    /// The turn runs in the folder it had: one the idle cleanup took is made again there, and one that cannot be refuses
    /// the turn as a session in recovery does. A sub-agent's is never made again for it.
    async fn ensure_checkout(&self, session: &str, view: &SessionView, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let Some(cwd) = [Some(view.runtime_cwd.as_str()), view.cwd.as_deref()].into_iter().flatten().find(|cwd| !cwd.is_empty()) else {
            return Ok(());
        };
        if let Some(since) = view.agent_since {
            return self.ops.wt.checkout_for_agent(std::path::Path::new(cwd), since, cancel).await.map_err(|failure| match failure.detail().cloned() {
                Some(detail) if failure.code() == Some(errors::WORKTREE_MISSING) => {
                    ScmFailure::coded_with_message(errors::WORKTREE_MISSING, detail, agent_folder_refusal(cwd))
                }
                _ => failure,
            });
        }
        match self.ops.wt.checkout_for_turn(std::path::Path::new(cwd), &self.ops.owner(session), cancel).await {
            Ok(restore::Checkout::Restored(record)) => {
                self.ops.make_dir(cwd, cancel).await?;
                self.identify_restored(&record, cwd).await;
                self.host.checkout_restored(session).await;
                // Who looked at the folder while it was gone looks again.
                if let Some(mut workspace) = self.live_workspace(session).await.filter(JsonValue::is_object) {
                    workspace["restoredAt"] = record.extra.get("restoredAt").cloned().unwrap_or_default();
                    self.host.publish_workspace(session, Some(workspace)).await;
                }
                Ok(())
            }
            Ok(_) => Ok(()),
            Err(failure) if failure.code() == Some(errors::WORKTREE_MISSING) => {
                tracing::warn!(session, "the turn's worktree cannot be made again: {failure}");
                Err(recovery_refusal(failure))
            }
            Err(failure) => Err(failure),
        }
    }

    /// Brings the worktree back that the cleanup saved and took from the conversation, where that is its folder. Turns wait for it; one
    /// that runs there already has brought it back itself.
    pub(super) async fn restore_archived(self: &Arc<Self>, session: &str, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let Some(taken) = self.ops.wt.retired_of_session(session, cancel).await?.filter(|taken| taken.saved.is_some()) else { return Ok(()) };
        // Neither a removal nor another move of the conversation runs meanwhile; where one does, its folder is not this one any more.
        let Ok(_moving) = self.gate.begin_transition(session, "restore") else { return Ok(()) };
        let Some(view) = self.host.session(session).filter(|view| view.agent_since.is_none()) else { return Ok(()) };
        let cwd = if view.runtime_cwd.is_empty() { view.cwd.as_deref().unwrap_or_default() } else { &view.runtime_cwd };
        if !is_within(&taken.record.path, cwd) {
            return Ok(());
        }
        let Ok(_held) = self.gate.hold_checkout_folder("", &taken.record.path, true) else { return Ok(()) };
        self.ensure_checkout(session, &view, cancel).await
    }

    pub(super) async fn prepare_turn_workspace(
        self: &Arc<Self>,
        session: &str,
        start: TurnStart,
        cancel: &CancellationToken,
    ) -> Result<Option<JsonValue>, ScmFailure> {
        let view = self.hosted(session)?;
        if let Some(stored) = read_session_workspace(view.workspace.as_ref()).filter(|w| w.state == TransitionState::Recovery) {
            return Err(recovery_refusal(errors::missing(None, stored.worktree_id.clone(), Some(stored.cwd.clone()))));
        }
        self.ensure_checkout(session, &view, cancel).await?;
        let mut result = None;
        if let Some(intent) = self.intent_for(session, &view).await? {
            let options = Options { confirm_large: intent.confirm_large || start.confirm_large, own_turn: true, ..Options::default() };
            match self.provision_intent(session, intent.clone(), &start.submission_id, &start.prompt, options, cancel).await {
                Ok(provisioned) => result = Some(provisioned),
                // The settings default never blocks a task outside a git repository.
                Err(failure) if !intent.explicit && errors::is_unsupported_repo_fallback(failure.code(), failure.detail()) => {
                    self.set_intent(session, None);
                    return Ok(None);
                }
                Err(failure) => return Err(failure),
            }
        }
        self.host.run_pending_setup(session, cancel).await?;
        Ok(result)
    }

    /// Re-enter the retained worktree now, or arm the lazy creation for the next message.
    /// `provision` creates and enters right away, so typed failures (large repository, disk,
    /// busy) reach the sender while its draft is still unsent. A creation decides the project
    /// folder's uncommitted changes: without `carry_changes` it refuses with
    /// WORKTREE_DIRTY_CHOICE; `leave` starts at HEAD and leaves them.
    pub(super) async fn request_worktree(
        self: &Arc<Self>,
        session: &str,
        input: RequestWorktree,
        own_turn: bool,
        cancel: &CancellationToken,
    ) -> Result<JsonValue, ScmFailure> {
        let name_hint = valid_name(input.name.as_deref())?;
        if input.carry_changes.as_deref().is_some_and(|c| !CARRY_CHOICES.contains(&c)) {
            return Err(plain(format!("carryChanges must be one of {}.", CARRY_CHOICES.join(", "))));
        }
        if input.provision {
            self.host.ensure_session(session).await?;
        }
        let current = self.workspace(session)?;
        assert_revision(current.revision, input.expected_revision)?;
        if current.is_bound() {
            return Ok(json!({ "revision": current.revision, "workspace": current.to_value(), "pending": false }));
        }
        let taken = self.ops.wt.retired_of_session(session, cancel).await?.is_some();
        if taken || self.ops.session_worktree(session, cancel).await?.is_some() {
            // Read only when a worktree the cleanup took cannot be made again and a new one is created.
            let options = Options {
                expected_revision: input.expected_revision,
                changes: input.provision.then(|| input.carry_changes.clone().unwrap_or_else(|| "ask".into())),
                confirm_large: input.confirm_large,
                name_hint: name_hint.clone(),
                tx_id: input.tx_id.clone(),
                own_turn,
                base: input.base.clone(),
                ..Options::default()
            };
            let entered = self.run_worktree(session, None, options, cancel).await?;
            return Ok(with_fields(entered, vec![("pending", json!(false))]));
        }
        let prior = self.intent(session);
        let intent = Intent {
            name: name_hint.or_else(|| prior.as_ref().and_then(|p| p.name.clone())),
            confirm_large: input.confirm_large || prior.as_ref().is_some_and(|p| p.confirm_large),
            explicit: true,
            armed: true,
            tx_id: prior.as_ref().and_then(|p| p.tx_id.clone()),
        };
        self.set_intent(session, Some(intent.clone()));
        if input.provision {
            let options = Options {
                expected_revision: input.expected_revision,
                changes: Some(input.carry_changes.clone().unwrap_or_else(|| "ask".into())),
                own_turn,
                confirm_large: intent.confirm_large,
                base: input.base.clone(),
                ..Options::default()
            };
            return match self.provision_intent(session, intent, &input.tx_id, &input.prompt, options, cancel).await {
                Ok(provisioned) => Ok(with_fields(provisioned, vec![("pending", json!(false))])),
                Err(failure) => {
                    // A refused move (uncommitted changes to decide, busy, …) is never re-armed
                    // for the next turn, where nobody could answer it.
                    self.set_intent(session, prior);
                    Err(failure)
                }
            };
        }
        let workspace = self.workspace(session)?;
        Ok(json!({ "revision": workspace.revision, "workspace": workspace.to_value(), "pending": true }))
    }

    /// Run in `branch`'s checkout; a selected branch settles the session's location, so no
    /// worktree intent stays armed.
    pub(super) async fn select_branch(
        self: &Arc<Self>,
        session: &str,
        input: SelectBranch,
        own_turn: bool,
        in_place: Option<FirstTurn>,
        cancel: &CancellationToken,
    ) -> Result<JsonValue, ScmFailure> {
        self.host.ensure_session(session).await?;
        let current = self.workspace(session)?;
        if current.branch.as_deref() == Some(input.branch.as_str()) && current.worktree_id.is_some() {
            assert_revision(current.revision, input.expected_revision)?;
            self.set_intent(session, None);
            return Ok(json!({ "revision": current.revision, "workspace": current.to_value() }));
        }
        let options = Options {
            expected_revision: input.expected_revision,
            confirm_large: input.confirm_large,
            own_turn,
            tx_id: mixdog_js::js_trim(&input.tx_id).to_owned(),
            in_place,
            ..Options::default()
        };
        let result = self.run_branch(session, &input.branch, input.create, options, cancel).await?;
        self.set_intent(session, None);
        Ok(result)
    }
}
