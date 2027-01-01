//! Requests that rewrite or copy a thread's history: fork, clear and rewind.

use super::*;
use crate::session::inheritance::KeptLoaded;

impl SessionHandle {
    pub(super) async fn fork_source(&self, idle: bool) -> Result<ForkSource, CoreError> {
        let (tx, rx) = oneshot::channel();
        self.send_to_actor(Inbox::ForkPlan { idle, tx }).await?;
        rx.await.map_err(|_| self.closing())?
    }

    /// The history a copy of `source` takes is still there. Of a running turn's source only what stands before the turn's input
    /// is copied, so the rows the turn adds meanwhile (where the log ends) do not count.
    pub(in crate::session) async fn require_fork_source(&self, source: &ForkSource, idle: bool) -> Result<(), CoreError> {
        let actual = self.fork_source(idle).await?;
        let (was, is) = (&source.revision, &actual.revision);
        let moved = was.log_id != is.log_id || was.revision != is.revision || (source.active_input.is_none() && was.end != is.end);
        if moved || actual.context_rev != source.context_rev || actual.active_input != source.active_input {
            return Err(super::super::actor::history_conflict());
        }
        Ok(())
    }

    pub(in crate::session) async fn completed_history(&self, source: &ForkSource) -> Result<Vec<Value>, CoreError> {
        let mut rows = self.history_context().read_past_damage().await?;
        self.require_fork_source(source, false).await?;
        if let Some(input) = &source.active_input {
            let at = rows.iter().position(|(item, _)| item == input).ok_or_else(super::super::actor::history_conflict)?;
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
        if params.before_position.is_some() || params.through_position.is_some() {
            return self.fork_at(params).await;
        }
        let directory = self.directory.upgrade().ok_or_else(|| self.closing())?;
        let heirs = super::super::SessionDirectory::over(directory.clone());
        let _source_kept = KeptLoaded::hold(self);
        // The fork copies durable history: what the session holds unwritten (a turn's rows in flight, or what a failed save
        // held after the disk recovered) is written first. A write that fails leaves it unwritten, and the plan refuses.
        let (tx, rx) = oneshot::channel();
        self.send_to_actor(Inbox::WritesLanded { tx }).await?;
        rx.await.map_err(|_| self.closing())?.map_err(|_| super::super::actor::history_conflict())?;
        let source = self.fork_source(false).await?;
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
        }
        if let Some(route) = &params.route {
            let pick = super::super::new_route::draft_pick(route);
            let effective = self.deps.new_route.adopt(&heir, Some(&pick)).await.map_err(|message| mixdog_core_base::support::failed("route", message))?;
            heir_route(&mut header, pick, &effective)?;
        }
        let header = self.fresh_copy_header(header);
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
        let _heir_kept = KeptLoaded::hold(&created);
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

    /// `thread/fork` at a message: a new thread whose history continues this one's stored history, ahead of the prompt at
    /// `beforePosition` or through the turn of the reply at `throughPosition`. Its one first record names where it branches off
    /// and holds its prompt and tools, so what its model is told is stored before anyone can list or open it; nothing of this
    /// thread is copied or written.
    async fn fork_at(&self, params: ThreadForkParams) -> Result<Reply, CoreError> {
        use super::super::owner_opens;
        use super::super::seams::StoredUndoTarget;
        let refused = |message: &str| mixdog_core_base::support::failed("inheritance", message);
        let gone = || refused("inheritFrom: that message is no longer in this conversation, so it cannot be forked from");
        let alone = params.into_thread_id.is_none() && params.route.is_none() && params.compact != Some(true);
        let (position, through) = match (params.before_position, params.through_position) {
            (Some(position), None) if alone => (position, false),
            (None, Some(position)) if alone => (position, true),
            _ => return Err(CoreError::InvalidParams { path: "params".into(), expected: "one position, and nothing of the new session beside it".into() }),
        };
        // A bot has one chat, and what is asked of it there is held with it: its log and its members' sessions in a room too.
        let own = mixdog_core_base::rooms::ids::agent_id_of_home_session(self.id.as_str()).is_some()
            || mixdog_core_base::rooms::ids::is_room_thread_session_id(self.id.as_str());
        if own || mixdog_store::agent_mode::session_mode_of(&**self.cell.header.load()) == "agent" {
            return Err(refused("inheritFrom: a bot has one chat, so it cannot be forked from a message"));
        }
        let directory = self.directory.upgrade().ok_or_else(|| self.closing())?;
        // Asked before the write below lands: a turn that ends meanwhile may have stored its end after it.
        let running = self.cell.run.load_full().map(|run| run.turn.clone());
        let (tx, rx) = oneshot::channel();
        self.send_to_actor(Inbox::WritesLanded { tx }).await?;
        rx.await.map_err(|_| self.closing())?.map_err(|_| super::super::actor::history_conflict())?;

        let (view, source) = (self.cell.view.load_full(), self.cell.header.load_full());
        self.deps.store.unheld(&self.id).await;
        let token = mixdog_rt::CancellationToken::new();
        let (store, thread) = (self.deps.store.clone(), self.id.clone());
        let (read, prompt) = on_lane_wait(self.deps.lanes.io, &token, move |lane| {
            // A prompt the fork stops ahead of is one a rewind can name.
            let prompt = if through { None } else { store.rewind_target(lane, &thread, &position)? };
            Ok::<_, CoreError>((store.undo_history(lane, &thread, &position)?, prompt))
        })
        .await??;
        let StoredUndoTarget::Found { row, suffix, has_earlier_turn_message, .. } = read.target else { return Err(gone()) };
        if !through && (prompt.is_none() || has_earlier_turn_message) {
            return Err(gone());
        }
        if read.history_rev != view.lineage {
            return Err(super::super::actor::history_conflict());
        }
        let turn = row.record.turn.as_ref();
        if through && turn.is_some_and(|turn| running.is_some_and(|running| running.as_str() == turn.as_str())) {
            return Err(refused("inheritFrom: that reply's turn is still running, so it cannot be forked from yet"));
        }
        let kept = match turn {
            _ if !through => 0,
            Some(turn) => suffix.iter().rposition(|at| at.record.turn.as_ref() == Some(turn)).map_or(1, |last| last + 1),
            // Rows of no turn (a copied conversation's) run up to the next prompt.
            None => {
                let next =
                    |at: &super::super::seams::StoredUndoRow| at.record.turn.is_some() || at.record.role.as_ref().is_some_and(|role| role.as_str() == "user");
                suffix.iter().skip(1).position(next).map_or(suffix.len(), |next| next + 1)
            }
        };
        let (kept, left) = suffix.split_at(kept);
        let (level, end) = kept.last().map_or((row.level, row.ordinal), |last| (last.level, last.ordinal + 1));
        if read.lineage.len() - level >= super::super::store::MAX_LINEAGE {
            return Err(refused("inheritFrom: this session is a fork of too many forks to be forked from a message"));
        }
        let session = read.lineage[level].0.clone();
        let log_id = if level == 0 {
            self.log_id.to_string()
        } else {
            let (store, session) = (self.deps.store.clone(), session.clone());
            on_lane_wait(self.deps.lanes.io, &token, move |lane| store.read_log_id(lane, &session)).await??
        };
        let inherited = read.lineage.get(level + 1).and_then(|(_, end)| *end);
        let malformed = |_| CoreError::Internal { incident_id: "fork-base".into() };
        let base = mixdog_store::schema::record::Base {
            session: mixdog_store::schema::bounded::Text::try_from(session.as_str()).map_err(malformed)?,
            log_id: mixdog_store::schema::bounded::Text::try_from(log_id.as_str()).map_err(malformed)?,
            end_ordinal_exclusive: end,
            cut: inherited.map(|end| read.base_cut.map_or(end, |cut| cut.min(end))),
        };

        // Handed back as a rewind hands it back, for the fork's composer.
        let restored = match &prompt {
            Some(prompt) => {
                let revision = HistoryRevision { log_id: self.log_id.to_string(), end, revision: read.history_rev };
                let preview = RewindPreview { revision, item: prompt.target.iid.clone().into() };
                let mut restored = self.rewind_restore(&preview, true).await?.unwrap_or_else(|| json!({}));
                if restored.get("text").is_none() {
                    restored["text"] = json!(prompt.target.text);
                }
                Some(restored)
            }
            None => None,
        };

        let mut header = super::super::actor::fork_header(&source);
        heir_place(&directory.deps, &mut header).await?;
        root_heir_identity(&mut header);
        // The sub-agents the source ran, and its own row as a worker, are the source's.
        for key in [mixdog_store::archived_agent::HEADER_KEY, "worker"] {
            header.shift_remove(key);
        }
        // It is a task of its own, whichever client its source is from.
        if !header.get("desktopSession").is_some_and(Value::is_object) {
            header.insert("desktopSession".into(), json!({ "classification": "task", "projectPath": null }));
        }
        let mut header = self.fresh_copy_header(header);
        let before = header.clone();
        for key in super::super::inheritance::carry_sources(&mut header, &before, &source, &self.id) {
            header.shift_remove(key);
        }
        // A fork that keeps a conversation reads it from the cache its source wrote; the notes the source's rows hold may be cut.
        if prompt.as_ref().is_none_or(|prompt| prompt.previous.is_some()) {
            use super::super::thread_switches::PREFIX_SENT_AT;
            if let Some(sent) =
                source.get("lastProviderSendAt").filter(|sent| sent.as_f64().is_some_and(|sent| sent > 0.0)).or_else(|| source.get(PREFIX_SENT_AT))
            {
                header.insert(PREFIX_SENT_AT.into(), sent.clone());
            }
            if let Some(reroot) = super::super::worktree::heir_reroot(&source, &header) {
                header.insert("workspaceReroot".into(), reroot);
            }
            if prompt.is_some() || !left.is_empty() {
                let changes: Vec<_> = super::super::reminders::retell(&header).collect();
                for change in changes {
                    mixdog_store::header_patch::apply(&mut header, &change);
                }
            }
        }
        // Forked ahead of the first prompt it is a new conversation, which that prompt names.
        if prompt.as_ref().is_none_or(|prompt| prompt.previous.is_some())
            && let Some(title) = source.get("title")
        {
            header.insert("title".into(), title.clone());
        }
        // What the turns left out made goes with them, as after a rewind; a card written after them of a launch the fork keeps
        // is shown again.
        let cut = |turn: Option<&str>| turn.is_some_and(|turn| left.iter().any(|at| at.record.turn.as_ref().is_some_and(|gone| gone.as_str() == turn)));
        if let Some(change) = super::super::skill_grants::after_rewind(&header, &cut) {
            mixdog_store::header_patch::apply(&mut header, &change);
        }
        let mut cards = serde_json::Map::new();
        let mut unshown = Vec::new();
        for (key, entry) in owner_opens::entries(&source).filter(|(_, entry)| !cut(entry.owner_turn())) {
            let row = owner_opens::row_id(key, entry.generation);
            if left.iter().any(|at| at.record.iid.as_str() == row) {
                unshown.push((key.to_owned(), entry.row.clone()));
            } else {
                cards.insert(key.to_owned(), source[owner_opens::VISUAL_OPENS_KEY][key].clone());
            }
        }
        if !cards.is_empty() {
            header.insert(owner_opens::VISUAL_OPENS_KEY.into(), Value::Object(cards));
        }

        let heir = directory.mint_session_id();
        let header =
            directory.deps.empty_surface.compose_unstored(&heir, header).await.map_err(|message| mixdog_core_base::support::failed("session", message))?;
        let heirs = super::super::SessionDirectory::over(directory.clone());
        self.deps.sensitive.carry(&self.id, &heir);
        let made = directory
            .create(CreateSpec {
                id: Some(heir.clone()),
                header,
                base: Some(base),
                op: None,
                op_audience: None,
                method: Method("thread/fork/create"),
                params: Value::Null,
                seed: None,
                settings: None,
                starting: None,
            })
            .await;
        let created = match made {
            Ok(created) => created,
            Err(error) => {
                // Even a failed create can leave files after an uncertain storage result.
                heirs.discard(&heir).await;
                return Err(error);
            }
        };
        for (key, row) in unshown {
            if let Err(error) = heirs.record_owner_open(&heir, key, row).await {
                tracing::warn!("fork {}: a card of its source is not shown: {error}", heir.as_str());
            }
        }
        let held = created.cell.header.load();
        let mut reply = json!({
            "thread": *created.cell.view.load_full().summary,
            "messages": created.history_context().len().await?,
            "compacted": false,
            "provider": held.get("provider").cloned().unwrap_or(Value::Null),
            "model": held.get("model").cloned().unwrap_or(Value::Null),
        });
        if let Some(restored) = restored {
            reply["restoredPrompt"] = restored;
        }
        Ok(Reply::Value(reply))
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
        let preview = RewindPreview { revision, item: mixdog_core_api::ids::ItemId::from(stored.target.iid) };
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
        for key in ["text", "pastedImages", "pastedTexts", "content", "notice"] {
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
        let typed = body.pointer("/meta/transcript/displayText").and_then(Value::as_str).map(str::to_owned);
        let store = self.deps.attachments.clone();
        on_lane_wait(self.deps.lanes.io, &mixdog_rt::CancellationToken::new(), move |lane| {
            super::super::restore_hydrate::rewind_restore(&store, lane, &content, typed.as_deref(), restore_files)
        })
        .await?
    }
}
