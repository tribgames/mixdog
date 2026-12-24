//! Creating threads: the created links, a new thread's record, and the start of a thread from a request.

use super::*;

/// Whether a `turn/start` was refused for the message itself (empty, or an attachment its model does not take).
pub(in crate::session) fn refused_prompt(error: &CoreError) -> bool {
    matches!(error, CoreError::DomainError { code: Some(code), .. } if code.as_ref() == super::super::actor::SUBMIT_REFUSED || code.starts_with("media-"))
}

impl DirInner {
    /// Joined to its tree before the count moves: a preparation that reads the count after this finds the link, until the
    /// session's catalog row holds it ([`Self::unlink_created`]). Whether the session was linked.
    pub(super) fn register_created(&self, header: &Header, id: &ThreadId) -> bool {
        let linked = mixdog_store::summary::session_visibility(header) == "agent-only";
        if linked {
            let mut links = lock(&self.created_links);
            for parent in super::super::sub_agent_retention::parent_ids(header, id.as_str()) {
                links.entry(parent).or_default().push(id.as_str().to_owned());
            }
        }
        self.created.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        linked
    }

    /// `child` is no longer joined to its tree from here: its catalog row holds its links (its first record, which carries
    /// the row, is durable), or it was never made, or it was deleted. A tree read takes the links before the rows
    /// ([`SessionDirectory::join_created`]), so it finds the child in one or the other.
    pub(super) fn unlink_created(&self, child: &ThreadId) {
        lock(&self.created_links).retain(|_, children| {
            children.retain(|linked| linked != child.as_str());
            !children.is_empty()
        });
    }

    /// Thread `id` was deleted: its Stop latches ([`super::super::control::StopLatches::forget`]), what the store kept for its
    /// reads, and its links as a created child or as the parent of one go.
    pub(crate) fn forget_deleted(&self, id: &ThreadId) {
        self.stop_latches.forget(id);
        self.deps.store.forget(id);
        if let Some(ops) = lock(&self.thread_ops).upgrade() {
            ops.forget(id);
        }
        self.unlink_created(id);
        lock(&self.created_links).remove(id.as_str());
    }

    /// A new thread: its `session` record is its first durable write; the reply follows it.
    pub(crate) async fn create(&self, spec: CreateSpec) -> Result<Arc<SessionHandle>, CoreError> {
        // The create settling, whichever way, is a busy-state change (`rt.wakeDeferredWarmups`):
        // a warm parked on it re-checks.
        let _settled = super::super::prewarm_signals::WakeOnDrop(self.deps.code_graph_prewarm.clone());
        let _creating = InFlight::enter(&self.creating);
        let id = spec.id.unwrap_or_else(|| self.mint_session_id());
        let mut header = spec.header;
        header.insert("id".into(), Value::String(id.as_str().to_owned()));
        // Every session this core creates is born with its count of the times calls have left its context: the one its
        // header was copied with (a fork's), else 0. A session without the key is one an earlier build or a migration
        // wrote, whose earlier calls are not known (`SessionActor::new`).
        header.entry(mixdog_protocol::tool_call_ids::CALL_EPOCH_KEY).or_insert(json!(0));
        // A new thread names no other session's sidecars yet: its reference set is known from its first record (Node's
        // `withOffloadSources` at its first save), not left unknown for every prune to scan. A fork reading a base's
        // rows names what they name: it holds none, and its transcript is scanned.
        if spec.base.is_none() && !mixdog_store::offload_sources::holds_set(&header) {
            let held = mixdog_store::offload_sources::sources(&header);
            mixdog_store::offload_sources::set_sources(&mut header, held);
        }
        let log_id = uuid::Uuid::new_v4().simple().to_string()[..24].to_owned();
        let op = op_ref(spec.op.as_ref(), &spec.method, &spec.params, spec.op_audience)?;
        // Only a control start holds its id before the create.
        let control = spec.starting.is_some();
        let session = Record::Session(SessionRecord {
            v: SESSION_RECORD_VERSION,
            id: Text::try_from(id.as_str()).map_err(|_| invalid("threadId"))?,
            log_id: Text::try_from(log_id.as_str()).expect("24 hex"),
            base: spec.base,
            origin: None,
            op,
            control,
            header: Slot::Inline(header.clone()),
        });
        let mut state = SessionState::new(self.deps.limits.view_items);
        state.header = Arc::new(header.clone());
        let lineage = self.lineage_of(&id, &header);
        let (tx, rx) = oneshot::channel();
        let (handle, launch) = {
            let mut shard = self.lock_shard(&id);
            self.admitting(&id)?;
            match (shard.get(&id), &spec.starting) {
                (None, None) if !lock(&self.teardowns).contains_key(&id) => {}
                (Some(Slot_::Starting(mark)), Some(starting)) if Arc::ptr_eq(mark, &starting.mark) => {}
                // The start's hold was let go (shutdown drains every slot).
                (None, Some(_)) => return Err(CoreError::ThreadClosing { thread_id: id.clone() }),
                _ => return Err(exists()),
            }
            // A control start's liveness goes on as the thread's: an adoption that listed the start syncs the thread.
            let liveness = spec.starting.as_ref().map_or_else(Arc::default, |starting| starting.mark.clone());
            let (handle, launch) = self.spawn(
                id.clone(),
                state,
                control,
                liveness,
                lineage,
                log_id,
                0,
                LogInit::Create,
                Init::Create { session, tx: Some(tx), value: json!({}), seed: spec.seed, settings: spec.settings, kept: spec.method.as_str() == "thread/fork" },
                None,
                ResumedToolsMode::None,
                true,
            );
            shard.insert(id.clone(), Slot_::Loaded(handle.clone()));
            self.deps.store.retain(&id);
            (handle, launch)
        };
        let linked = self.register_created(&header, &id);
        launch();
        // The slot is the actor's from here: a failed first record, an unwind or any other end of the actor releases it
        // (`release`), whether or not this caller is still waiting, so no way out of this wait removes anything. The first
        // record's answer (the catalog row with it) is awaited apart from this caller, which may stop waiting: the links
        // joined above go once it came, or once the actor ended without one.
        let (answer, answered) = oneshot::channel();
        let (directory, child) = (self.me.clone(), id.clone());
        tokio::spawn(async move {
            let first = rx.await;
            if linked && let Some(directory) = directory.upgrade() {
                directory.unlink_created(&child);
            }
            let _ = answer.send(first);
        });
        answered
            .await
            .ok()
            .ok_or_else(|| CoreError::ThreadClosing { thread_id: id.clone() })?
            .map_err(|_| CoreError::ThreadClosing { thread_id: id.clone() })??;
        match self.loaded(&id) {
            Some(loaded) if Arc::ptr_eq(&loaded, &handle) => Ok(loaded),
            _ => Err(CoreError::ThreadClosing { thread_id: id }),
        }
    }
}

impl DirInner {
    /// A new thread whose history continues `base`: its first record is written, then it is opened from its log, as a thread
    /// that inherits rows is.
    pub(in crate::session) async fn create_linked(
        &self,
        id: &ThreadId,
        mut header: Header,
        base: mixdog_store::schema::record::Base,
    ) -> Result<Arc<SessionHandle>, CoreError> {
        let failed = |error: super::super::seams::BarrierError| match error {
            super::super::seams::BarrierError::Failed { io_kind, .. } | super::super::seams::BarrierError::Indeterminate { io_kind, .. } => {
                CoreError::BarrierFailed { scope: "thread".into(), io_kind }
            }
        };
        header.insert("id".into(), Value::String(id.as_str().to_owned()));
        header.entry(mixdog_protocol::tool_call_ids::CALL_EPOCH_KEY).or_insert(json!(0));
        let log_id = uuid::Uuid::new_v4().simple().to_string()[..24].to_owned();
        let record = Arc::new(Record::Session(SessionRecord {
            v: SESSION_RECORD_VERSION,
            id: Text::try_from(id.as_str()).map_err(|_| invalid("threadId"))?,
            log_id: Text::try_from(log_id.as_str()).expect("24 hex"),
            base: Some(base),
            origin: None,
            op: None,
            control: false,
            header: Slot::Inline(header),
        }));
        let token = mixdog_rt::CancellationToken::new();
        let (codec, encoding) = (self.deps.codec.clone(), record.clone());
        let encoded = mixdog_core_base::support::on_lane_wait(self.deps.lanes.cpu, &token, move |lane| codec.encode(lane, &encoding)).await??;
        let (store, thread) = (self.deps.store.clone(), id.clone());
        let first = super::super::seams::CommitRecord { record, encoded };
        let retired = mixdog_core_base::support::on_lane_wait(self.deps.lanes.durability, &token, move |lane| {
            store.create_log(lane, &thread, &first).map(|(log, _)| log.retire(lane))
        })
        .await?
        .map_err(failed)?;
        if let Err(error) = retired.await {
            tracing::warn!("fork {}: its first writer did not settle: {error}", id.as_str());
        }
        self.deps.store.indexed(id).await?;
        self.open(id, &CallContext::internal("inheritance")).await
    }
}

impl SessionDirectory {
    /// The `thread/start` thread up to its seated route (`createSession`, `seedToolSurface`, the draft's route): under `id` when one is
    /// given (a new task's address comes from its receipt), else under a minted one. A new task's attempt passes its `attempt`, whose
    /// step enters the draft step where the draft's workflow, orchestration mode (when `configure`: Node's `configureDraft` runs on a
    /// `reserved` receipt only) and route are applied (Node's `setWorkflow`, `setOrchestrationMode`, `setRoute`, awaited in that order
    /// after `client.create` returned, session-host-lifecycle.ts:765-779).
    pub(in crate::session) async fn begin_thread(
        &self,
        req: &CoreRequest,
        params: &ThreadStartParams,
        id: Option<ThreadId>,
        attempt: Option<(&super::super::new_task::StepCell, bool)>,
    ) -> Result<Arc<SessionHandle>, CoreError> {
        let control = params.kind == ThreadStartKind::Control;
        let mut header = self.start_header(params).await?;
        // `createSession`'s tool surface and `seedToolSurface`, for the id it will have.
        // A new task's address is given (`client.create` at the reserved address).
        let reserved = id.is_some();
        let id = id.unwrap_or_else(|| self.inner.mint_session_id());
        // The control session is followed by the config's adoption from before its route is first resolved.
        let starting = if control { Some(self.inner.start(&id)?) } else { None };
        // The route the thread begins on is settled first: the tools and the prompt below are
        // composed for it, as Node composes the session from `rt.route`.
        let pick = params.draft.as_ref().and_then(|draft| draft.route.as_ref()).map(super::super::new_route::draft_pick);
        // A draft's route is saved after the session exists in Node (`configureDraft`), so the session is created against the config as
        // it is before it. A thread of a narrowed profile is created on its route: Node boots a headless or heartbeat runtime with
        // the route (`createHeadlessSessionRuntime`), and no `setRoute` follows.
        if pick.is_some() && !control && super::super::session_options::header_tool_profile(&header).is_none() {
            self.inner.deps.new_tools.creating(&id);
        }
        // Node's session exists before the draft's `setRoute` saves the route: the thread follows the settings counter from here.
        let settings = self.inner.deps.compaction.settings_changes(&id).map(super::super::actor::SettingsFollow::begin);
        // The control session is created before any model is chosen (`ensureControlSession`): its route is not refused for lacking one.
        let route = if control {
            self.inner.deps.new_route.adopt_control(&id).await
        } else {
            if let Some((step, configure)) = attempt {
                self.configure_draft(&id, params, step, configure, pick.is_some()).await?;
            }
            self.inner.deps.new_route.adopt(&id, pick.as_ref()).await
        }
        .map_err(|message| mixdog_core_base::support::failed("route", message))?;
        // A first prompt the route does not take is refused while nothing of the thread exists.
        if !control && let Some(input) = &params.initial_input {
            let named = |key: &str| route.get(key).and_then(Value::as_str).unwrap_or_default();
            let sent = json!({ "input": input });
            let admitted = super::super::handle::admit_prompt(&*self.inner.deps.prompt_intake, &id, named("provider"), named("model"), &sent);
            super::super::handle::cancellable(&req.ctx.cancel, admitted).await??;
        }
        // The route keys only a created record carries (`presetName`, the wire id, the preset's chain …);
        // the route's own fields are seated once the thread exists.
        let created = super::super::new_route::create_keys(&route).map_err(|message| mixdog_core_base::support::failed("route", message))?;
        for (key, value) in created {
            header.insert(key, value);
        }
        // Until the thread is published, any way out abandons the seed; the actor owns it after.
        let seeded = super::super::seams::SeededThread::new(self.inner.deps.new_tools.clone(), id.clone());
        let seeding = if control { self.inner.deps.new_tools.seed_control(&id, &header) } else { self.inner.deps.new_tools.seed(&id, &header) };
        let header = seeding.await.map_err(tools_failed)?;
        let handle = self
            .inner
            .create(CreateSpec {
                id: Some(id),
                header,
                base: None,
                op: req.op.clone(),
                op_audience: req.op.as_ref().map(|_| {
                    mixdog_store::schema::bounded::Digest::try_from(mixdog_core_base::ops::replay_audience(&req.ctx).as_str().to_owned())
                        .expect("audience digest is well formed")
                }),
                method: req.method,
                params: req.params.clone(),
                seed: Some(seeded),
                settings,
                starting,
            })
            .await?;
        // A test build of a new task may end here: the record is written and the creation has not returned (Node's daemon made
        // the session and its answer to `client.create` was lost).
        if reserved {
            super::super::new_task::crash_gate("created");
        }
        self.inner.deps.new_route.seat(&handle.id).await.map_err(|message| mixdog_core_base::support::failed("route", message))?;
        // `contextTokens` is on a created record only when set; the seat writes the route's, null when none.
        if handle.cell.header.load().get("contextTokens") == Some(&Value::Null) {
            handle
                .request(CoreRequest {
                    method: Method("thread/header/patch"),
                    params: json!({ "threadId": handle.id, "set": {}, "unset": ["contextTokens"] }),
                    op: None,
                    ctx: CallContext::internal("route"),
                })
                .await?;
        }
        // The control session is created before any model is chosen.
        if !control {
            self.start_on_ready_route(&handle.id).await;
        }
        self.session_started(&handle, &req.ctx).await;
        Ok(handle)
    }

    /// The header a `thread/start` begins with, before its tools are composed: its stamps, its cwd and classification, and the
    /// session's options.
    pub(super) async fn start_header(&self, params: &ThreadStartParams) -> Result<Header, CoreError> {
        let now = self.inner.deps.clock.now_ms();
        let mut header = Header::new();
        header.insert("createdAt".into(), json!(now));
        header.insert("updatedAt".into(), json!(now));
        header.insert("lastUsedAt".into(), json!(now));
        // The project the request names: its own path, else the new task's draft (`submitNewTask(prompt, options, draft)`).
        // The desktop's control session is its own kind, not inferred (Node: `ensureControlSession`): the task
        // workspace, no project, no classification.
        let control = params.kind == ThreadStartKind::Control;
        let project = if control {
            None
        } else {
            params
                .project_path
                .clone()
                // `requiredNewTaskDraft` kept the draft's path trimmed.
                .or_else(|| params.draft.as_ref().and_then(|draft| draft.project_path.as_deref()).map(|path| mixdog_js::js_trim(path).to_owned()))
                .filter(|path| !path.trim().is_empty())
        };
        if let Some(path) = &project {
            header.insert("cwd".into(), json!(path));
        } else if matches!(params.kind, ThreadStartKind::Task | ThreadStartKind::Control) {
            // A task runs in the task workspace, resolved by the core as Node's host resolves it (`TaskWorkspace`);
            // the tools below are composed for that folder.
            let folder = self.inner.deps.task_workspace.path().await.map_err(|message| mixdog_core_base::support::failed("session", message))?;
            header.insert("cwd".into(), json!(folder));
        }
        // A session the desktop creates for a new task or a project is classified by the project it names, as the host
        // writes it (`resolveSessionWorkspace`, session-host.ts:535-553, passed to `session.create`, stored by
        // `lifecycle.mjs:61`): `{classification:'project', projectPath}` or `{classification:'task', projectPath:null}`.
        // The control session is created with `desktopSession: null` (`ensureControlSession`): none is written.
        if !control && (project.is_some() || params.draft.is_some()) {
            let classified = match &project {
                Some(path) => json!({ "classification": "project", "projectPath": path }),
                None => json!({ "classification": "task", "projectPath": null }),
            };
            header.insert("desktopSession".into(), classified);
        }
        // The name the user gave the draft is the task's own title from its creation on, as a rename would leave it.
        if let Some(raw) = params.draft.as_ref().and_then(|draft| draft.title.as_deref()).filter(|raw| !control && !mixdog_js::js_trim(raw).is_empty()) {
            super::super::actor::user_titled_keys(&mut header, super::super::actor::user_title(raw)?, now);
        }
        // Node's `sessionOptions` always applies: with no options a Lead is `full`, denied the goal tools.
        super::super::session_options::write_header(&params.session.clone().unwrap_or_default(), &mut header);
        Ok(header)
    }

    /// A new task's draft applied to its thread in Node's order, after `client.create` returned (session-host-lifecycle.ts:765-779):
    /// the workflow, the orchestration mode (both only when `configure`: Node's `configureDraft` runs on a `reserved` receipt only),
    /// then the route's turn at the quit gate. Each step that runs enters the draft step.
    pub(super) async fn configure_draft(
        &self,
        id: &ThreadId,
        params: &ThreadStartParams,
        step: &super::super::new_task::StepCell,
        configure: bool,
        routed: bool,
    ) -> Result<(), CoreError> {
        let closing = self.inner.deps.new_tasks.closing();
        let draft = params.draft.as_ref();
        let settings = &self.inner.deps.draft_settings;
        // `requiredNewTaskDraft` kept the draft's workflow id trimmed.
        if let Some(workflow) =
            draft.and_then(|draft| draft.workflow_id.as_deref()).map(mixdog_js::js_trim).filter(|workflow| configure && !workflow.is_empty())
        {
            step.set(super::super::new_task::Step::Configuring);
            super::super::new_task::quit_gate("setWorkflow", &closing).await;
            if let Err(error) = settings.set_workflow(id, workflow).await {
                // A draft can remember a workflow deleted since; it starts on the built-in Default (:770-772).
                if !super::super::new_task::workflow_not_found(&error) {
                    return Err(error);
                }
                settings.set_workflow(id, "default").await?;
            }
        }
        let mode = draft.and_then(|draft| draft.orchestration_mode).and_then(|mode| serde_json::to_value(mode).ok());
        if let Some(Value::String(mode)) = mode.filter(|_| configure) {
            step.set(super::super::new_task::Step::Configuring);
            super::super::new_task::quit_gate("setOrchestrationMode", &closing).await;
            settings.set_orchestration_mode(id, &mode).await?;
        }
        if routed {
            step.set(super::super::new_task::Step::Configuring);
            super::super::new_task::quit_gate("setRoute", &closing).await;
        }
        Ok(())
    }

    /// `dispatchSessionStart(deps, reason, signal)` (`session-create.mjs` `buildSession`, right after `materializeSession`): the
    /// runtime's new session fires `SessionStart` before anything else uses it, and the context its handlers add is stored
    /// ahead of the first user turn as a reminder and its ack (`rt.session.messages.push(..)`, `updatedAt` stamped with
    /// them). Best-effort: a hook problem, or rows that could not be stored, never fail the creation; a caller that gave
    /// up stops the wait (`runAbortable(signal, ..)`).
    pub(super) async fn session_started(&self, handle: &Arc<SessionHandle>, ctx: &CallContext) {
        let header = handle.cell.header.load_full();
        let context = tokio::select! {
            context = self.inner.deps.lifecycle.session_start(&handle.id, &header) => context,
            () = ctx.cancel.cancelled() => return,
        };
        let Some(rows) = super::super::lifecycle_hooks::session_start_rows(&context) else { return };
        // Model context only, never displayed: rows of no turn.
        let rows: Vec<Value> = rows.into_iter().map(|body| json!({ "body": body, "visible": false })).collect();
        let commit = CoreRequest {
            method: Method("thread/roomRows/commit"),
            params: json!({ "rows": rows }),
            op: None,
            ctx: CallContext::internal("session-start-hook"),
        };
        if let Err(error) = handle.request(commit).await {
            tracing::warn!("session {}: the SessionStart hook context was not stored: {error}", handle.id.as_str());
        }
    }

    /// The draft's worktree, entered before the first prompt (Node: after the draft's route, workflow and mode).
    /// `cwd` becomes the managed worktree; the classification keeps the project. The control session has
    /// no draft (`ensureControlSession`, not `createNewTask`): whatever draft a control start names enters nothing.
    pub(in crate::session) async fn enter_draft_worktree(
        &self,
        handle: &Arc<SessionHandle>,
        req: &CoreRequest,
        params: &ThreadStartParams,
    ) -> Result<(), CoreError> {
        if let Some(worktree) = params.draft.as_ref().and_then(|draft| draft.worktree.as_ref()).filter(|_| params.kind != ThreadStartKind::Control) {
            let input = params.initial_input.as_ref().and_then(|input| serde_json::to_value(input).ok());
            self.inner.deps.new_place.enter_worktree(&handle.id, worktree, input.as_ref(), &req.ctx.cancel).await?;
        }
        Ok(())
    }

    /// The first prompt of a started thread, as `turn/start`; the turn's answer. A first prompt the session refuses leaves no
    /// thread behind.
    pub(in crate::session) async fn first_turn(&self, handle: &Arc<SessionHandle>, req: &CoreRequest, input: TurnInput) -> Result<Option<Value>, CoreError> {
        let started = handle
            .request(CoreRequest {
                method: Method("turn/start"),
                params: json!({
                    "threadId": handle.id,
                    "opId": req.op.as_ref().map_or(String::new(), |op| format!("{op}:turn")),
                    "input": input,
                }),
                op: req.op.as_ref().map(|op| OpId::from(format!("{op}:turn"))),
                ctx: req.ctx.clone(),
            })
            .await;
        if started.as_ref().is_err_and(refused_prompt) {
            let _ = super::super::delete::delete_session(&self.inner, handle.id.as_str(), None).await;
        }
        Ok(match started? {
            Reply::Value(turn) => Some(turn),
            Reply::Subscribe(_) => None,
        })
    }

    /// The reply of a `thread/start`: the thread's feed from its last items, its subscription counted ([`super::super::handle::CountedFeed`]).
    pub(in crate::session) fn subscribed(&self, handle: &Arc<SessionHandle>, result: Value) -> Subscribe {
        let feed: Arc<dyn mixdog_core_api::FeedSource> = handle.subscriptions.clone();
        Subscribe { result, feed, window: Window::LastItems(200), resume_from: None }
    }

    /// The control `thread/start` of a paired phone: the one control thread every relay connection is answered with, as Node's
    /// host answered every phone call that named no session from its one control session (`ensureControlSession`,
    /// session-host-transport.ts:235 at v1.4.5). Each connection subscribes it on its own (the reply's feed); a reload or another
    /// phone gets the same thread for as long as it exists, and a new one is started once it does not (deleted, or swept as a
    /// blank record an hour after the last phone left). The starts are serialized, so phones arriving together share one.
    ///
    /// The reply's attach is admitted before the reply is made ([`DirInner::admit_attach`], under the shard lock an unload takes),
    /// so no close is admitted between the lookup and the attach: an unload that came first left the slot, and the thread is opened
    /// again; a close for good (a delete, the shutdown) makes the next thread the phones'. The caller never retries.
    pub(super) async fn remote_control(&self, req: &CoreRequest, params: &ThreadStartParams) -> Result<Reply, CoreError> {
        let _turn = self.inner.remote_control.acquire().await.expect("the remote-control gate is never closed");
        let get = || lock(&self.inner.remote_thread).clone();
        let put = |value: Option<ThreadId>| *lock(&self.inner.remote_thread) = value;
        loop {
            let handle = match get() {
                Some(id) => match self.inner.open(&id, &req.ctx).await {
                    Ok(handle) => handle,
                    Err(CoreError::ThreadNotFound { .. } | CoreError::ThreadClosing { .. }) => {
                        put(None);
                        continue;
                    }
                    Err(error) => return Err(error),
                },
                None => {
                    let handle = self.begin_thread(req, params, None, None).await?;
                    put(Some(handle.id.clone()));
                    handle
                }
            };
            match self.inner.admit_attach(&handle) {
                AttachAdmission::Admitted => {
                    let result = json!({ "thread": *handle.cell.view.load_full().summary });
                    let feed: Arc<dyn mixdog_core_api::FeedSource> = Arc::new(super::super::handle::AdmittedFeed::new(handle.subscriptions.clone()));
                    return Ok(Reply::Subscribe(Subscribe { result, feed, window: Window::LastItems(200), resume_from: None }));
                }
                AttachAdmission::Unloaded => continue,
                AttachAdmission::Closed => put(None),
            }
        }
    }
}
