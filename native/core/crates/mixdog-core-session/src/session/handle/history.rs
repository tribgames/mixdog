//! Requests that rewrite or copy a thread's history: fork, clear and rewind.

use super::*;

impl SessionHandle {
    pub(super) async fn fork_source(&self, idle: bool) -> Result<ForkSource, CoreError> {
        let (tx, rx) = oneshot::channel();
        self.send_to_actor(Inbox::ForkPlan { idle, tx }).await?;
        rx.await.map_err(|_| self.closing())?
    }

    pub(in crate::session) async fn require_fork_source(&self, source: &ForkSource, idle: bool) -> Result<(), CoreError> {
        let actual = self.fork_source(idle).await?;
        if actual.revision != source.revision || actual.active_input != source.active_input {
            return Err(super::super::actor::history_conflict());
        }
        Ok(())
    }

    pub(in crate::session) async fn completed_history(&self, source: &ForkSource) -> Result<Vec<Value>, CoreError> {
        let mut rows = self.history_context().read().await?;
        self.require_fork_source(source, false).await?;
        // Asked before the running turn is cut off: a fork at its own prompt names a row that cut removes.
        let cut = match &source.cut {
            Some((named, through)) => {
                let at = rows.iter().position(|(item, _)| item == named).ok_or_else(|| {
                    mixdog_core_base::support::failed("inheritance", "inheritFrom: that message is no longer in the conversation the model holds (it was compacted), so it cannot be forked from")
                })?;
                // Through a reply: its tool calls keep their results, up to the next user row.
                Some(if *through { rows.iter().skip(at + 1).position(|(_, body)| body["role"] == "user").map_or(rows.len(), |next| at + 1 + next) } else { at })
            }
            None => None,
        };
        if let Some(input) = &source.active_input {
            let at = rows.iter().position(|(item, _)| item == input).ok_or_else(super::super::actor::history_conflict)?;
            rows.truncate(at);
        }
        if let Some(at) = cut {
            rows.truncate(at);
        }
        Ok(rows.into_iter().map(|(_, body)| body).collect())
    }

    pub(super) async fn commit_history(&self, req: CoreRequest, revision: HistoryRevision) -> Result<Reply, CoreError> {
        let (tx, rx) = oneshot::channel();
        self.send_to_actor(Inbox::CheckedHistory { req, revision, tx }).await?;
        rx.await.map_err(|_| self.closing())?
    }

    pub(in crate::session) fn history_context(&self) -> super::super::run::ModelContext {
        super::super::run::ModelContext {
            store: self.deps.store.clone(),
            sensitive: self.deps.sensitive.clone(),
            lanes: self.deps.lanes,
            thread: self.id.clone(),
            input: mixdog_core_api::ids::ItemId::from(String::new()),
        }
    }

    /// `thread/fork`: a new thread whose conversation continues the source's completed history.
    pub(super) async fn fork(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let params: ThreadForkParams =
            serde_json::from_value(req.params.clone()).map_err(|_| CoreError::InvalidParams { path: "params".into(), expected: "ThreadForkParams".into() })?;
        let directory = self.directory.upgrade().ok_or_else(|| self.closing())?;
        let heirs = super::super::SessionDirectory::over(directory.clone());
        // The fork copies durable history: what the session holds unwritten (a turn's rows in flight, or what a failed save
        // held after the disk recovered) is written first. A write that fails leaves it unwritten, and the plan refuses.
        // A running turn may store a row between the two asks.
        let mut asked = 0;
        let mut source = loop {
            let (tx, rx) = oneshot::channel();
            self.send_to_actor(Inbox::WritesLanded { tx }).await?;
            rx.await.map_err(|_| self.closing())?.map_err(|_| super::super::actor::history_conflict())?;
            asked += 1;
            match self.fork_source(false).await {
                Err(CoreError::PreconditionFailed { .. }) if asked < 20 => {}
                answered => break answered?,
            }
        };
        let through = params.through_position.is_some();
        if let Some(position) = params.through_position.as_deref().or(params.before_position.as_deref()) {
            let iid = super::super::reads::history_cursor_iid(position)
                .ok_or_else(|| CoreError::InvalidParams { path: "params".into(), expected: "a history position".into() })?;
            source.cut = Some((mixdog_core_api::ids::ItemId::from(iid.to_owned()), through));
        }
        let compact = params.compact == Some(true);
        if let Some(heir) = &params.into_thread_id {
            if heirs.try_stored_header(heir).await?.is_some() {
                return heirs.carry_into(self, heir, &source, super::super::inheritance::CarryMode::Existing { compact }).await;
            }
            if heir == &self.id {
                return Err(mixdog_core_base::support::failed("inheritance", "inheritFrom: a session cannot inherit from itself"));
            }
        }
        let visible_heir = params.into_thread_id.is_none();
        let heir = params.into_thread_id.unwrap_or_else(|| directory.mint_session_id());
        let mut header = source.header.clone();
        // The desktop's `inheritSession` creates the heir where the source's Project is (or in the task workspace) with a
        // fresh classification, never in the source's worktree; an inherit into an existing thread keeps that thread's place.
        if visible_heir {
            heir_place(&directory.deps, &mut header).await?;
            root_heir_identity(&mut header);
            // A fork asked for at a message is a task of its own, also when it leaves a bot's chat.
            if source.cut.is_some() && !header.get("desktopSession").is_some_and(Value::is_object) {
                header.insert("desktopSession".into(), json!({ "classification": "task", "projectPath": null }));
            }
        }
        if let Some(route) = &params.route {
            let pick = super::super::new_route::draft_pick(route);
            let effective = self.deps.new_route.adopt(&heir, Some(&pick)).await.map_err(|message| mixdog_core_base::support::failed("route", message))?;
            heir_route(&mut header, pick, &effective)?;
        }
        let mut header = self.fresh_copy_header(header);
        let base = if visible_heir { self.fork_base(&source).await? } else { None };
        // The user's invocations of skills reserved for them stay with the turns that made them, as after a rewind.
        if header.contains_key(super::super::skill_grants::USER_INVOKED_KEY) && (source.cut.is_some() || source.active_input.is_some()) {
            let left = self.turns_left_out(&source).await?;
            if let Some(change) = super::super::skill_grants::after_rewind(&header, &|turn| turn.is_some_and(|turn| left.contains(turn))) {
                mixdog_store::header_patch::apply(&mut header, &change);
            }
        }
        if let Some(base) = base {
            let result = self.fork_linked(&directory, &heir, header, base, &source, params.route.is_some(), compact).await;
            if result.is_err() {
                heirs.discard(&heir).await;
            }
            return result;
        }
        let created = match directory
            .create(CreateSpec {
                id: Some(heir.clone()),
                header,
                base: None,
                // Creation alone is not a completed fork.
                op: None,
                op_audience: None,
                method: Method("thread/fork/create"),
                params: Value::Null,
                seed: None,
                settings: None,
                starting: None,
            })
            .await
        {
            Ok(created) => created,
            Err(error) => {
                if visible_heir {
                    // Even a failed create can leave files after an uncertain storage result.
                    heirs.discard(&heir).await;
                }
                return Err(error);
            }
        };
        let result = async {
            if params.route.is_some() {
                directory.deps.new_route.seat(&created.id).await.map_err(|message| mixdog_core_base::support::failed("route", message))?;
            } else {
                directory.deps.new_route.boot(&created.id, &created.cell.header.load_full());
            }
            directory.deps.empty_surface.refresh_empty(&created.id).await.map_err(|message| mixdog_core_base::support::failed("session", message))?;
            heirs.carry_into(self, &created.id, &source, super::super::inheritance::CarryMode::New { compact }).await
        }
        .await;
        if result.is_err() {
            heirs.discard(&created.id).await;
        }
        result
    }

    /// Where a fork of `source` branches off the stored history; `None` where the store keeps no lineage.
    async fn fork_base(&self, source: &ForkSource) -> Result<Option<mixdog_store::schema::record::Base>, CoreError> {
        self.deps.store.unheld(&self.id).await;
        let (store, thread, end) = (self.deps.store.clone(), self.id.clone(), source.revision.end);
        let (cut, active) = (source.cut.clone(), source.active_input.clone());
        on_lane_wait(self.deps.lanes.io, &mixdog_rt::CancellationToken::new(), move |lane| {
            let cut = cut.as_ref().map(|(item, through)| (item.as_str(), *through));
            store.fork_base(lane, &thread, end, cut, active.as_ref().map(|item| item.as_str()))
        })
        .await?
    }

    /// The turns a fork of `source` leaves out: those of the stored rows from the point it stops at on.
    async fn turns_left_out(&self, source: &ForkSource) -> Result<std::collections::HashSet<String>, CoreError> {
        let stops = source.active_input.iter().map(|input| (input, false)).chain(source.cut.iter().map(|(item, through)| (item, *through)));
        let token = mixdog_rt::CancellationToken::new();
        let mut left = std::collections::HashSet::new();
        for (item, through) in stops {
            let (store, thread, position) = (self.deps.store.clone(), self.id.clone(), super::super::reads::record_position(item.as_str()));
            let read = on_lane_wait(self.deps.lanes.io, &token, move |lane| store.undo_history(lane, &thread, &position)).await??;
            let super::super::seams::StoredUndoTarget::Found { row, suffix, .. } = read.target else {
                return Err(super::super::actor::history_conflict());
            };
            let own = row.record.turn.as_ref().filter(|_| through);
            left.extend(suffix.iter().filter_map(|at| at.record.turn.as_ref()).filter(|turn| Some(*turn) != own).map(|turn| turn.as_str().to_owned()));
        }
        Ok(left)
    }

    /// A fork whose history continues the source's: every row the source shows up to `base` is shown as it is, those a
    /// compaction took out of the context included, and the model is told the conversation as it stood there.
    #[allow(clippy::too_many_arguments)]
    async fn fork_linked(
        &self,
        directory: &Arc<super::super::directory::DirInner>,
        heir: &ThreadId,
        header: mixdog_store::schema::record::Header,
        base: mixdog_store::schema::record::Base,
        source: &ForkSource,
        routed: bool,
        compact: bool,
    ) -> Result<Reply, CoreError> {
        // Marked from its first record: a process that ends before the fork is finished leaves a thread that tells its model
        // what it shows, and the mark names no copy of the next process.
        let mut header = header;
        super::super::inheritance::mark_carry(&mut header, &source.header, &self.id);
        let created = directory.create_linked(heir, header, base).await?;
        // The fork is listed already: a message sent to it waits here until its model context is settled.
        let _sends = created.submits.enter(&mixdog_rt::CancellationToken::new()).await.map_err(caller_cancelled)?;
        // Nobody watches the fork yet, and a summary of a long conversation outlasts the idle deadline.
        created.cell.retention.pin();
        let filled = self.fill_linked(directory, &created, source, routed, compact).await;
        created.cell.retention.unpin();
        filled
    }

    /// The source may go on meanwhile: the rows ahead of the fork's base stay as they are.
    async fn fill_linked(
        &self,
        directory: &Arc<super::super::directory::DirInner>,
        created: &Arc<SessionHandle>,
        source: &ForkSource,
        routed: bool,
        compact: bool,
    ) -> Result<Reply, CoreError> {
        let rows = created.history_context().read().await?;
        if routed {
            directory.deps.new_route.seat(&created.id).await.map_err(|message| mixdog_core_base::support::failed("route", message))?;
        } else {
            directory.deps.new_route.boot(&created.id, &created.cell.header.load_full());
        }
        directory.deps.empty_surface.refresh_empty(&created.id).await.map_err(|message| mixdog_core_base::support::failed("session", message))?;
        super::super::SessionDirectory::over(directory.clone())
            .carry_into(self, &created.id, source, super::super::inheritance::CarryMode::Linked { compact, rows })
            .await
    }

    /// The model context of a fork from here on, with the header change stored beside it. Refused once the fork took a
    /// conversation row after the `seen` ones.
    pub(in crate::session) async fn commit_context(
        &self,
        rows: Vec<(Option<mixdog_core_api::ids::ItemId>, Value)>,
        set: Value,
        unset: Value,
        seen: u64,
    ) -> Result<(), CoreError> {
        let replacement: Vec<Value> = rows
            .into_iter()
            .map(|(iid, body)| match iid {
                Some(iid) => json!({ "iid": iid.as_str(), "body": body }),
                None => json!({ "body": body }),
            })
            .collect();
        self.to_actor(CoreRequest {
            method: Method("thread/inheritedContext/commit"),
            params: json!({ "replacement": replacement, "set": set, "unset": unset, "conversationRows": seen }),
            op: None,
            ctx: mixdog_core_api::call::CallContext::internal("inheritance-durable"),
        })
        .await
        .map(drop)
    }

    pub(super) fn fresh_copy_header(&self, mut header: mixdog_store::schema::record::Header) -> mixdog_store::schema::record::Header {
        fresh_heir_state(&mut header);
        header.insert("inheritedFromSessionId".into(), json!(self.id));
        let now = json!(self.deps.clock.now_ms());
        for key in ["createdAt", "updatedAt", "lastUsedAt"] {
            header.insert(key.into(), now.clone());
        }
        header
    }

    /// The outgoing conversation is recovery data, not a prompt sized for a model.
    pub(super) async fn keep_cleared_copy(&self, source: &ForkSource) -> Result<Option<ThreadId>, CoreError> {
        let rows = self.completed_history(source).await?;
        if !super::super::route_session::has_user_conversation(&rows) {
            return Ok(None);
        }
        let directory = self.directory.upgrade().ok_or_else(|| self.closing())?;
        let heirs = super::super::SessionDirectory::over(directory.clone());
        let copy = directory.mint_session_id();
        let mut header = self.fresh_copy_header(source.header.clone());
        // A preserved copy has its source's provenance and title, but not its lifecycle.
        for key in ["title", "titleSource", "titleLocked", "name"] {
            if let Some(value) = source.header.get(key) {
                header.insert(key.into(), value.clone());
            }
        }
        header.shift_remove("workspace"); // The source still owns its worktree.
        let saved = async {
            directory
                .create(CreateSpec {
                    id: Some(copy.clone()),
                    header,
                    base: None,
                    op: None,
                    op_audience: None,
                    method: Method("thread/clear/copy"),
                    params: Value::Null,
                    seed: None,
                    settings: None,
                    starting: None,
                })
                .await?;
            heirs.carry_into(self, &copy, source, super::super::inheritance::CarryMode::Recovery { rows }).await
        }
        .await;
        if let Err(error) = saved {
            heirs.discard(&copy).await;
            return Err(error);
        }
        Ok(Some(copy))
    }

    /// `thread/clear`. With `rebuildPrompt` (an agent chat's reset, `session-ops.mjs clear`) it is refused while a turn runs, and
    /// the emptied thread's prompt and tool surface are composed again from the current rules as a new thread's are; the answer
    /// is `{ promptRebuilt }`, whether that was applied.
    pub(super) async fn clear(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let params: ThreadClearParams =
            serde_json::from_value(req.params.clone()).map_err(|_| CoreError::InvalidParams { path: "params".into(), expected: "ThreadClearParams".into() })?;
        let rebuild = params.rebuild_prompt == Some(true);
        if rebuild && self.cell.run.load().is_some() {
            return Err(mixdog_core_base::support::failed("session", "The session is running a turn; wait for it to finish."));
        }
        // `runtime.clear` answers false without a session, which the host turns into this refusal for a rebuilding reset
        // (`session-reset.mjs`: `result === false && (archiveAs || reset.rebuildPrompt)`).
        if rebuild {
            let directory = self.directory.upgrade().ok_or_else(|| self.closing())?;
            if !super::super::SessionDirectory::over(directory).holds_session(&self.id).await? {
                return Err(mixdog_core_base::support::failed("session", "The conversation could not be cleared."));
            }
        }
        let reply = if matches!(req.ctx.caller, Caller::Connection(_)) {
            let _waited = if self.cell.gated.load(std::sync::atomic::Ordering::SeqCst) { Some(self.fork_source(true).await?) } else { None };
            let _serial = self.submits.enter(&req.ctx.cancel).await.map_err(caller_cancelled)?;
            let source = self.fork_source(true).await?;
            let copy = self.keep_cleared_copy(&source).await?;
            let result = self.commit_history(req, source.revision).await;
            let undo_blocked = matches!(&result, Err(CoreError::DomainError { code: Some(code), .. }) if code.as_ref() == mixdog_protocol::UndoErrorCode::UndoPending.as_str());
            if (undo_blocked
                || matches!(
                    result,
                    Err(CoreError::PreconditionFailed { .. }
                        | CoreError::BarrierFailed { .. }
                        | CoreError::WindowFull { .. }
                        | CoreError::OpIdConflict { .. }
                        | CoreError::OpFenced { .. })
                ))
                && let (Some(copy), Some(directory)) = (copy, self.directory.upgrade())
            {
                super::super::SessionDirectory::over(directory).discard(&copy).await;
            }
            result?
        } else {
            self.to_actor(req).await?
        };
        if !rebuild {
            return Ok(reply);
        }
        let directory = self.directory.upgrade().ok_or_else(|| self.closing())?;
        let rebuilt = directory.deps.empty_surface.refresh_empty(&self.id).await.map_err(|message| mixdog_core_base::support::failed("session", message))?;
        Ok(Reply::Value(json!({ "promptRebuilt": rebuilt })))
    }
}

impl SessionHandle {
    /// `rewindToItem` (`rewind.mjs`): the prompt's restore payload is built from its stored content before any history
    /// changes, so a refusal (`restoreFiles: false` over a file part) or an attachment read error leaves the
    /// conversation untouched; the actor then rewinds, and the payload rides its reply.
    pub(super) async fn rewind(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let params: ThreadRewindParams = serde_json::from_value(req.params.clone())
            .map_err(|_| CoreError::InvalidParams { path: "params".into(), expected: "ThreadRewindParams".into() })?;
        let mut req = req;
        // Only the stored history's answer names a target to the actor.
        if let Some(params) = req.params.as_object_mut() {
            params.shift_remove("target");
        }
        // Idle is asked first, as it always was: a running thread answers that, whatever the id names.
        let (tx, rx) = oneshot::channel();
        self.send_to_actor(Inbox::RewindRevision { tx }).await?;
        let revision = rx.await.map_err(|_| self.closing())??;
        let Some((stored, previous)) = self.stored_rewind(params.item_id.as_str(), &req.ctx.cancel).await? else {
            return Err(CoreError::ItemNotFound { thread_id: self.id.clone(), item_id: params.item_id });
        };
        // An open loop goes with the rewind when it removes the turn that opened it, however old that turn: the turns it
        // removes are read from the stored history, not only from the rows in view. So do the user's invocations of skills
        // reserved for them made in those turns, and the cards of work those turns launched.
        let wanted = [super::super::turn_loop::HEADER_KEY, super::super::skill_grants::USER_INVOKED_KEY, super::super::owner_opens::VISUAL_OPENS_KEY]
            .iter()
            .any(|key| self.cell.header.load().contains_key(*key));
        let turns = if wanted { self.rewound_turns(&stored, &req.ctx.cancel).await? } else { Vec::new() };
        // The actor refuses a target read at another revision than the one the history stands at.
        req.params["target"] = json!({
            "revision": stored.rev,
            "ordinal": stored.target.ordinal,
            "text": stored.target.text,
            "removed": stored.cut.removed,
            "messages": stored.cut.messages,
            "previous": previous,
            "turns": turns,
        });
        let preview = RewindPreview { revision, item: mixdog_core_api::ids::ItemId::from(stored.target.iid), text: stored.target.text };
        // Nothing is committed yet: a cancelled request leaves the restore's reads where they wait.
        let restore = mixdog_rt::Scope::new()
            .cancel(&req.ctx.cancel)
            .run(self.rewind_restore(&preview, params.restore_files != Some(false)))
            .await
            .done()
            .ok_or_else(super::super::seams::turn_read_cancelled)??;
        let (reply, restore) = match (self.commit_history(req, preview.revision).await?, restore) {
            (Reply::Value(value), Some(restore)) => (value, restore),
            (reply, _) => return Ok(reply),
        };
        let mut value = reply;
        for key in ["pastedImages", "pastedTexts", "content", "notice"] {
            if let Some(found) = restore.get(key) {
                value[key] = found.clone();
            }
        }
        Ok(Reply::Value(value))
    }

    /// Resolve the exact row the actor previewed, including a prompt archived by a compaction.
    pub(in crate::session) async fn rewind_restore(&self, preview: &RewindPreview, restore_files: bool) -> Result<Option<Value>, CoreError> {
        let rows = self.history_context().read().await?;
        let body = match rows.into_iter().find(|(iid, _)| iid == &preview.item) {
            Some((_, body)) => body,
            None => {
                let directory = self.directory.upgrade().ok_or_else(|| self.closing())?;
                let found = super::super::SessionDirectory::over(directory).history_row(&self.id, preview.item.as_str()).await?;
                match found.map(|(_, row)| row.body) {
                    Some(mixdog_store::schema::blob::Slot::Inline(body)) => body,
                    _ => return Err(super::super::actor::history_conflict()),
                }
            }
        };
        let Some(content) = body.get("content").filter(|content| content.is_array()).cloned() else {
            return Ok(None);
        };
        let (store, text) = (self.deps.attachments.clone(), preview.text.clone());
        on_lane_wait(self.deps.lanes.io, &mixdog_rt::CancellationToken::new(), move |lane| {
            super::super::restore_hydrate::rewind_restore(&store, lane, &content, &text, restore_files)
        })
        .await?
    }
}
