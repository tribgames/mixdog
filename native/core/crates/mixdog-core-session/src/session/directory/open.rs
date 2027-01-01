//! Opening a thread: its load, the actor it spawns, its control cell, and the resumed tools it refreshes.

use super::*;

impl DirInner {
    pub(in crate::session) fn loaded(&self, id: &ThreadId) -> Option<Arc<SessionHandle>> {
        match self.lock_shard(id).get(id) {
            Some(Slot_::Loaded(handle)) => Some(handle.clone()),
            _ => None,
        }
    }

    /// The loaded thread `id`, kept loaded until its actor took the report the hold goes with.
    pub(super) fn loaded_for_notice(&self, id: &ThreadId) -> Option<(Arc<SessionHandle>, NoticeHold)> {
        match self.lock_shard(id).get(id) {
            Some(Slot_::Loaded(handle)) => Some((handle.clone(), NoticeHold::enter(&handle.cell))),
            _ => None,
        }
    }

    pub(super) fn open(&self, id: &ThreadId, ctx: &CallContext) -> impl Future<Output = Result<Arc<SessionHandle>, CoreError>> + Send {
        self.open_with(id, ctx, true)
    }

    /// `for_use`: the thread is opened for use, not for a delete or an op record.
    pub(super) async fn open_with(&self, id: &ThreadId, ctx: &CallContext, for_use: bool) -> Result<Arc<SessionHandle>, CoreError> {
        let mut rx = {
            let mut shard = self.lock_shard(id);
            self.admitting(id)?;
            match shard.get(id) {
                Some(Slot_::Loaded(handle)) => {
                    let handle = handle.clone();
                    if for_use {
                        handle.cell.opened_for_use.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    drop(shard);
                    if for_use {
                        self.ensure_resumed_for_use(&handle);
                    }
                    return Ok(handle);
                }
                Some(Slot_::Loading(rx, loading_for_use, _)) => {
                    if for_use {
                        loading_for_use.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                    (**rx).clone()
                }
                // A control start's minted id has no thread yet.
                Some(Slot_::Starting(_)) => return Err(CoreError::ThreadNotFound { thread_id: id.clone() }),
                None => {
                    let (tx, rx) = watch::channel(None);
                    self.opens.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let opening = Arc::new(rx.clone());
                    let loading_for_use = Arc::new(std::sync::atomic::AtomicBool::new(for_use));
                    shard.insert(id.clone(), Slot_::Loading(opening.clone(), loading_for_use.clone(), false));
                    let me = self.me.upgrade().expect("the directory is alive while used");
                    let thread = id.clone();
                    let cause = match &ctx.caller {
                        mixdog_core_api::call::Caller::Internal(name) => load_cause().map_or_else(|| (*name).to_owned(), |cause| format!("{name}:{cause}")),
                        mixdog_core_api::call::Caller::Connection(connection) => format!("connection:{}", connection.0),
                    };
                    mixdog_rt::spawn("session-open", TaskClass::Work, async move {
                        let result = me.load_for_open(&thread, for_use).await;
                        let result = me.publish_opened(&thread, &opening, &loading_for_use, result);
                        if let Ok(handle) = &result {
                            let header = handle.cell.header.load_full();
                            mixdog_rt::turn_trace!(
                                "[session-load] session={thread} owner={} kind={} cause={cause}",
                                super::super::close::owner_named(&header),
                                if for_use { "use" } else { "record" },
                            );
                            if for_use {
                                me.spawn_resumed_tools(handle.clone());
                            } else if loading_for_use.load(std::sync::atomic::Ordering::SeqCst) {
                                me.ensure_resumed_for_use(handle);
                            }
                        }
                        tx.send_replace(Some(result));
                    });
                    rx
                }
            }
        };
        let loaded = tokio::select! {
            biased;
            _ = ctx.cancel.cancelled() => Err(CoreError::ConnectionClosed),
            result = rx.wait_for(Option::is_some) => match result {
                Ok(value) => value.clone().expect("waited for Some"),
                Err(_) => Err(CoreError::ThreadClosing { thread_id: id.clone() }),
            },
        }?;
        if for_use {
            self.ensure_resumed_for_use(&loaded);
        }
        Ok(loaded)
    }

    pub(super) fn spawn_resumed_tools(&self, handle: Arc<SessionHandle>) {
        let (generation, cancel) = handle.resumed_tools.start_task();
        let guard = ResumedToolsGuard(handle.resumed_tools.clone(), generation);
        let resumed_tools = self.deps.resumed_tools.clone();
        drop(mixdog_rt::spawn("resume-tools", TaskClass::Work, async move {
            let _guard = guard;
            Self::refresh_resumed_tools(resumed_tools, handle, generation, cancel).await;
        }));
    }

    pub(super) fn ensure_resumed_for_use(&self, handle: &Arc<SessionHandle>) {
        handle.cell.opened_for_use.store(true, std::sync::atomic::Ordering::SeqCst);
        if !handle.cell.closed.load(std::sync::atomic::Ordering::SeqCst) && handle.image_gate.take_pending() {
            drop(mixdog_rt::spawn("image-gate", TaskClass::Work, image_gate_run(self.deps.clone(), handle.id.clone(), handle.image_gate.clone())));
        }
        if !handle.resumed_tools.try_promote(&handle.cell.closed) {
            return;
        }
        self.boot_route(handle);
        self.spawn_resumed_tools(handle.clone());
        if let Err(tokio::sync::mpsc::error::TrySendError::Full(msg)) = handle.inbox.try_send(super::super::actor::Inbox::PromotedForUse) {
            let inbox = handle.inbox.clone();
            drop(mixdog_rt::spawn("promote-for-use", TaskClass::Work, async move {
                let _ = inbox.send(msg).await;
            }));
        }
    }

    /// Boots the thread's live route on its header and readies it in the background.
    pub(super) fn boot_route(&self, handle: &SessionHandle) {
        self.deps.new_route.boot(&handle.id, &handle.cell.header.load_full());
        let route = self.deps.new_route.clone();
        let prepared = handle.id.clone();
        drop(mixdog_rt::spawn("route-prepare", TaskClass::Work, async move { route.prepare(&prepared).await }));
    }

    pub(in crate::session) fn ensure_resumed_for_use_loaded(&self, id: &ThreadId, cell: &Arc<ControlCell>) {
        if let Some(handle) = self.loaded(id).filter(|handle| Arc::ptr_eq(&handle.cell, cell)) {
            self.ensure_resumed_for_use(&handle);
        }
    }

    /// The load of a cold open: past the teardowns and the conversion it waits on, then the thread's resume (tool surface, route)
    /// when it is opened for use. An open a person waits for: one that took long says which step did.
    pub(super) async fn load_for_open(&self, thread: &ThreadId, for_use: bool) -> Loaded {
        let began = self.deps.clock.now_ms();
        wait_closing(&self.held_closed, thread).await;
        wait_closing(&self.teardowns, thread).await;
        if let Some(there) = self.arriving.get().and_then(|arriving| arriving.arriving(thread)) {
            there.await;
        }
        self.admitting(thread)?;
        let waited = self.deps.clock.now_ms();
        let result = self.load(thread, for_use).await;
        let loaded = self.deps.clock.now_ms();
        if for_use && let Ok(handle) = &result {
            self.boot_route(handle);
        }
        let ended = self.deps.clock.now_ms();
        if ended - began >= SLOW_OPEN_MS {
            tracing::warn!(thread = thread.as_str(), before_ms = waited - began, load_ms = loaded - waited, tools_ms = ended - loaded, "slow session open");
        }
        result
    }

    /// Writes the opened thread's refreshed tool surface ([`super::super::ResumedTools`]) as one header
    /// patch guarded against stale overwrites and teardown cancellation; on a conflict with a
    /// concurrent header update, a freshly minted `mcpScopeId` is still adopted via a narrow CAS
    /// only when `cwd` still matches the scope's folder (if `cwd` moved while refreshing, the
    /// old-cwd scope is discarded and the refresh re-runs for the current `cwd`).
    pub(super) async fn refresh_resumed_tools(
        resumed_tools: Arc<dyn super::super::ResumedTools>,
        handle: Arc<SessionHandle>,
        generation: u64,
        cancel: CancellationToken,
    ) {
        if !handle.resumed_tools.try_enter(generation, &cancel, &handle.cell.closed) {
            return;
        }
        struct ScopeAdoptionGuard<'a> {
            resumed_tools: &'a dyn super::super::ResumedTools,
            scope: Option<String>,
        }
        impl Drop for ScopeAdoptionGuard<'_> {
            fn drop(&mut self) {
                if let Some(scope) = self.scope.take() {
                    self.resumed_tools.discard_scope(&scope);
                }
            }
        }
        fn header_with_cwd(base: &Arc<mixdog_store::schema::record::Header>, cwd: Option<&Value>) -> Arc<mixdog_store::schema::record::Header> {
            let mut next = (**base).clone();
            match cwd {
                Some(Value::Null) | None => {
                    next.shift_remove("cwd");
                }
                Some(value) => {
                    next.insert("cwd".to_owned(), value.clone());
                }
            }
            Arc::new(next)
        }
        let stopped = || cancel.is_cancelled() || handle.cell.closed.load(std::sync::atomic::Ordering::SeqCst);
        let mut open_header = handle.cell.header.load_full();
        loop {
            let change = tokio::select! {
                biased;
                _ = cancel.cancelled() => return,
                change = resumed_tools.refreshed(&handle.id, &open_header) => change,
            };
            let Some(change) = change else {
                if !stopped() {
                    handle.resumed_tools.mark_completed(generation);
                }
                return;
            };
            let minted_scope = change
                .set
                .get("mcpScopeId")
                .and_then(Value::as_str)
                .filter(|scope| open_header.get("mcpScopeId").and_then(Value::as_str) != Some(*scope))
                .map(str::to_owned);
            let mut adoption = ScopeAdoptionGuard { resumed_tools: resumed_tools.as_ref(), scope: minted_scope };
            if change.set.is_empty() && change.unset.is_empty() {
                if !stopped() {
                    handle.resumed_tools.mark_completed(generation);
                }
                return;
            }
            if stopped() {
                return;
            }
            let expected_scope = open_header.get("mcpScopeId").cloned().unwrap_or(Value::Null);
            let expected_closed = open_header.get("closed").cloned().unwrap_or(Value::Null);
            let expected_cwd = open_header.get("cwd").cloned().unwrap_or(Value::Null);
            let mut expect = serde_json::Map::new();
            for key in RESUMED_TOOLS_GUARD_KEYS {
                expect.insert((*key).to_owned(), open_header.get(*key).cloned().unwrap_or(Value::Null));
            }
            for key in change.set.keys().chain(&change.unset) {
                expect.entry(key.clone()).or_insert_with(|| open_header.get(key).cloned().unwrap_or(Value::Null));
            }
            let request = resume_tools_patch(&handle.id, json!(change.set), json!(change.unset), expect, &cancel);
            // Once sent, only the actor's answer says whether the header took the scope: leaving on a cancel here would
            // release a scope the header already names.
            match mixdog_core_api::ThreadHandle::request(handle.as_ref(), request).await {
                Ok(Reply::Value(value)) if value.get("conflict").is_some() => {
                    let conflict = &value["conflict"];
                    tracing::debug!(thread = handle.id.as_str(), "skipped stale resumed-tools header patch after concurrent header update");
                    let Some(scope) = adoption.scope.clone() else {
                        handle.resumed_tools.mark_completed(generation);
                        return;
                    };
                    if stopped() {
                        return;
                    }
                    match ScopeConflict::of(conflict, &expected_scope, &expected_cwd) {
                        ScopeConflict::Closed => return,
                        ScopeConflict::ScopeTaken => {
                            handle.resumed_tools.mark_completed(generation);
                            return;
                        }
                        ScopeConflict::CwdMoved(cwd) => {
                            drop(adoption);
                            open_header = header_with_cwd(&handle.cell.header.load_full(), cwd);
                            continue;
                        }
                        ScopeConflict::Ours => {}
                    }
                    let mut scope_expect = serde_json::Map::new();
                    scope_expect.insert("mcpScopeId".to_owned(), expected_scope.clone());
                    scope_expect.insert("closed".to_owned(), expected_closed);
                    scope_expect.insert("cwd".to_owned(), expected_cwd.clone());
                    let scope_request = resume_tools_patch(&handle.id, json!({ "mcpScopeId": scope }), json!([]), scope_expect, &cancel);
                    if let Ok(Reply::Value(v)) = mixdog_core_api::ThreadHandle::request(handle.as_ref(), scope_request).await
                        && v.get("dropped").is_none()
                    {
                        let Some(scope_conflict) = v.get("conflict") else {
                            adoption.scope = None;
                            handle.resumed_tools.mark_completed(generation);
                            return;
                        };
                        match ScopeConflict::of(scope_conflict, &expected_scope, &expected_cwd) {
                            ScopeConflict::Closed | ScopeConflict::Ours => {}
                            ScopeConflict::ScopeTaken => handle.resumed_tools.mark_completed(generation),
                            ScopeConflict::CwdMoved(cwd) => {
                                drop(adoption);
                                open_header = header_with_cwd(&handle.cell.header.load_full(), cwd);
                                continue;
                            }
                        }
                    }
                    return;
                }
                Ok(Reply::Value(value)) if value.get("dropped").is_some() => return,
                Ok(_) => {
                    adoption.scope = None;
                    handle.resumed_tools.mark_completed(generation);
                    return;
                }
                Err(CoreError::ThreadClosing { .. } | CoreError::Cancelled { .. }) => return,
                Err(error) => {
                    tracing::warn!(?error, thread = handle.id.as_str(), "the resumed thread's tool surface was not written");
                    return;
                }
            }
        }
    }

    /// J1 and J2 on io-interactive, then one decode on cpu-interactive.
    pub(super) async fn load(&self, id: &ThreadId, for_use: bool) -> Loaded {
        use mixdog_core_base::support::on_lane_wait;
        let deps = self.deps.clone();
        let token = CancellationToken::new();
        let began = std::time::Instant::now();
        // An open (for a turn, a carried mark, a worker's report) waits out full lanes rather than failing on them.
        deps.store.unheld(id).await;
        let (store, thread) = (deps.store.clone(), id.clone());
        let head = on_lane_wait(deps.lanes.io, &token, move |lane| store.read_head(lane, &thread)).await??;
        let headed = std::time::Instant::now();
        deps.store.unheld(id).await;
        let (store, thread) = (deps.store.clone(), id.clone());
        let (head, window) = on_lane_wait(deps.lanes.io, &token, move |lane| {
            let window = store.read_window(lane, &thread, &head);
            (head, window)
        })
        .await?;
        let mut window = window?;
        let windowed = std::time::Instant::now();
        let window_ends = super::super::store::take_window_ends(&mut window);
        let has_window_ends = window_ends.is_some();
        let (decode_deps, thread) = (deps.clone(), id.clone());
        let log = on_lane_wait(deps.lanes.cpu, &token, move |lane| decode_deps.store.decode(lane, &thread, head, window)).await??;
        let decoded = std::time::Instant::now();
        let ends: HashMap<String, TurnEndForm> = match window_ends {
            Some(ends) => ends,
            None => {
                // Fallback for non-StoreThreads implementations whose WindowRead carries no ends map.
                let marked = log.window.iter().any(|(_, row)| row.form == mixdog_store::schema::record::Form::Message && row.turn.is_some());
                if marked {
                    deps.store.unheld(id).await;
                    let (store, thread, rows) = (deps.store.clone(), id.clone(), log.window.len());
                    let (_, records, decor, _) = on_lane_wait(deps.lanes.io, &token, move |lane| store.history_tail_decor(lane, &thread, rows)).await??;
                    records.iter().zip(&decor).filter_map(|(record, decor)| Some((record.iid.as_str().to_owned(), decor.end?))).collect()
                } else {
                    HashMap::new()
                }
            }
        };
        let seed_tail = has_window_ends && log.tail.is_empty();
        let (fold_deps, thread) = (deps.clone(), id.clone());
        let opened = on_lane_wait(deps.lanes.cpu, &token, move |lane| fold_opened(lane, &fold_deps, thread, log, &ends, seed_tail)).await?;
        let folded = std::time::Instant::now();
        deps.store.unheld(id).await;
        let (store, thread) = (deps.store.clone(), id.clone());
        let fenced = on_lane_wait(deps.lanes.io, &token, move |lane| store.fenced_ops(lane, &thread)).await??;
        let fenced_at = std::time::Instant::now();
        let lineage = self.lineage_of(id, &opened.state.header);
        let (ready, recovered) = tokio::sync::oneshot::channel();
        let (handle, launch) = self.spawn(
            id.clone(),
            opened.state,
            opened.control,
            Arc::default(),
            lineage,
            opened.log_id,
            opened.next_ordinal,
            opened.log,
            Init::Open { fenced, ready },
            opened.seeded_tail,
            if for_use { ResumedToolsMode::Armed } else { ResumedToolsMode::PendingOpen },
            for_use,
        );
        // The gate shuts before the actor can take a send; for a use open, the history's images are imported in the
        // background and it opens when each has a verdict. A non-use open defers the scan until first use.
        if for_use {
            handle.image_gate.begin();
        } else {
            handle.image_gate.mark_pending();
        }
        launch();
        // Node recovers an interrupted turn before the session is returned (`turn-checkpoint-recovery.mjs:131`):
        // the first read sees the recovered conversation. A dropped actor ends the wait too.
        let _ = recovered.await;
        let recovered_at = std::time::Instant::now();
        if (recovered_at - began).as_millis() >= SLOW_OPEN_MS as u128 {
            let ms = |from: std::time::Instant, to: std::time::Instant| (to - from).as_millis() as u64;
            tracing::warn!(
                head_ms = ms(began, headed),
                window_ms = ms(headed, windowed),
                decode_ms = ms(windowed, decoded),
                fold_ms = ms(decoded, folded),
                fenced_ms = ms(folded, fenced_at),
                recover_ms = ms(fenced_at, recovered_at),
                "slow session load"
            );
        }
        // The history is read for its images once the recovery has settled it, never beside the recovery's own read.
        if for_use {
            drop(mixdog_rt::spawn("image-gate", mixdog_rt::TaskClass::Work, image_gate_run(deps.clone(), id.clone(), handle.image_gate.clone())));
        }
        Ok(handle)
    }

    /// P §8.3: a sub-agent's requests show on its parent's surface. A room member's requests show
    /// on its room's log (Node's room log carries the speaking member's `toolApproval`,
    /// `agent-room-turn.ts:278`, `agent-room-views.ts:89`), so a client on the log receives them
    /// and its response decides them in the member's thread (P §8.4).
    pub(super) fn lineage_of(&self, id: &ThreadId, header: &Header) -> Lineage {
        if let Some(log) = super::super::delegation::room_log_surface(id.as_str()) {
            return Lineage { surface: log, chain: Vec::new() };
        }
        let Some(parent) = header.get("parentSessionId").and_then(Value::as_str).filter(|parent| !parent.is_empty()).map(ThreadId::from) else {
            return Lineage::top_level(id);
        };
        match self.loaded(&parent) {
            Some(handle) => {
                let mut chain = handle.lineage.chain.clone();
                chain.push(parent);
                Lineage { surface: handle.lineage.surface.clone(), chain }
            }
            None => Lineage { surface: parent.clone(), chain: vec![parent] },
        }
    }

    /// Builds the handle, actor and durability task for `id`; the returned launch starts the tasks, the actor's with its
    /// [`SlotLease`]. A create calls it under the shard lock and launches after the lock is let go, so a task dropped at
    /// once (a runtime shutting down) releases its slot without that lock held.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn spawn(
        &self,
        id: ThreadId,
        state: SessionState,
        control: bool,
        liveness: Arc<Liveness>,
        lineage: Lineage,
        log_id: String,
        next_ordinal: u64,
        log: LogInit,
        init: Init,
        seeded_tail: Option<SeededTail>,
        resumed_tools_mode: ResumedToolsMode,
        opened_for_use: bool,
    ) -> (Arc<SessionHandle>, impl FnOnce() + use<>) {
        let deps = &self.deps;
        let limits = deps.limits;
        // The strip is part of the state the first view and the feed's first snapshot are built from: a session shown on its open
        // carries its shell pane at once.
        let mut state = state;
        if let Some(strip) = deps.shell_strips.strip(&id) {
            state.sections.shell_jobs = Some(strip);
        }
        let (ctl_tx, ctl_rx) = mpsc::channel(limits.control_lane);
        let (inbox_tx, inbox_rx) = mpsc::channel(limits.inbox);
        let (prod_tx, prod_rx) = mpsc::channel(limits.producer_lane);
        let (dur_tx, dur_in) = mpsc::channel(limits.window_records + limits.reserve_records + limits.control_lane + 1);
        let (dur_out, dur_rx) = mpsc::channel(8);
        #[cfg(feature = "replay-settled")]
        let settled = super::super::replay_settled::Lane::register(id.as_str(), &ctl_tx, &inbox_tx, &prod_tx);
        let epoch = new_epoch();
        let feed_id = FeedId::from(id.as_str());
        let view = self.first_view(&id, &feed_id, &state);
        let feed = deps.feeds.thread_feed(feed_id, epoch.clone(), view.clone());
        let surface = watch::Sender::new(Arc::new(deps.surfaces.surface(&id, &state.header)));
        let cell = self.control_cell(&id, liveness, &state, view, surface.subscribe(), ctl_tx, opened_for_use);
        let inbox = inbox_tx.downgrade();
        let resumed_tools = Arc::new(super::super::handle::ResumedToolsGate::default());
        match resumed_tools_mode {
            ResumedToolsMode::Armed => resumed_tools.begin(),
            ResumedToolsMode::PendingOpen => resumed_tools.mark_pending_open(),
            ResumedToolsMode::None => {}
        }
        let handle = SessionHandle::new(super::super::handle::HandleState {
            id: id.clone(),
            control,
            cell: cell.clone(),
            feed: feed.clone(),
            subscriptions: Arc::new(super::super::handle::CountedFeed::new(cell.clone(), feed.clone(), self.deps.devices.clone())),
            inbox: inbox_tx,
            producers: prod_tx.clone(),
            lineage: lineage.clone(),
            deps: deps.clone(),
            directory: self.me.clone(),
            log_id: Arc::from(log_id.as_str()),
            reactions: Default::default(),
            submits: Default::default(),
            resumed_tools: resumed_tools.clone(),
            loaded_seq: self.loads.fetch_add(1, std::sync::atomic::Ordering::SeqCst),
        });
        let (ended, actor_ended) = oneshot::channel();
        let lease = SlotLease { directory: self.me.clone(), id: id.clone(), cell: cell.clone(), _ended: ended };
        let mut durability = DurabilityTask::new(id.clone(), deps.store.clone(), deps.lanes.durability, limits.batch_bytes, log, dur_in, dur_out);
        lock(&self.journals).insert(id.clone(), Journal { cell: cell.clone(), retirer: durability.retirer(), actor_ended });
        let mut actor = SessionActor::new(
            id,
            deps.clone(),
            cell,
            feed,
            epoch,
            lineage,
            log_id,
            next_ordinal,
            state,
            surface,
            ActorChannels {
                ctl_rx,
                inbox_rx,
                inbox,
                prod_tx,
                prod_rx,
                dur_tx,
                dur_rx,
                directory: self.me.clone(),
                #[cfg(feature = "replay-settled")]
                settled,
            },
            self.residency.track_actor(),
        );
        if let Some(seed) = seeded_tail {
            actor.seed_tail(seed.units, seed.older);
        }
        if resumed_tools_mode != ResumedToolsMode::None {
            actor.arm_resumed_tools(resumed_tools);
        }
        let launch = move || {
            actor.hold(lease);
            mixdog_rt::spawn("session-durability", TaskClass::Work, durability.run());
            mixdog_rt::spawn("session-actor", TaskClass::Work, actor.run(init));
        };
        (handle, launch)
    }

    pub(super) fn first_view(&self, id: &ThreadId, feed_id: &FeedId, state: &SessionState) -> Arc<SessionView> {
        let deps = &self.deps;
        let mut view = SessionView::build(
            feed_id.clone(),
            Arc::new(deps.transcript.summary(id, &super::super::archive_trees::resolved_header(&deps.archive, id.as_str(), &state.header))),
            state,
            mixdog_app_protocol::v2::thread::StorageState::Ok,
            None,
        );
        // Node's store holds the agent scope from its first state (`initial-state.mjs:57`), and the scope needs only the header: a
        // `thread/read` answered before the actor's first publish shows it too (the actor publishes it as its load's first change).
        let agents = view.state.agents.take().unwrap_or_default();
        view.state.agents = Some(mixdog_app_protocol::v2::thread::ThreadAgents {
            agent_scope: Some(super::super::agent_registry::status_rows::agent_scope(id, &state.header)),
            ..agents
        });
        Arc::new(view)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn control_cell(
        &self,
        id: &ThreadId,
        liveness: Arc<Liveness>,
        state: &SessionState,
        view: Arc<SessionView>,
        surface: watch::Receiver<Arc<mixdog_tools::policy::SessionSurface>>,
        ctl_tx: mpsc::Sender<Ctl>,
        opened_for_use: bool,
    ) -> Arc<ControlCell> {
        let deps = &self.deps;
        Arc::new(ControlCell {
            thread: id.clone(),
            liveness,
            run: Default::default(),
            detached_tools: Default::default(),
            parent_tools: Default::default(),
            turn_chain: Default::default(),
            queued: Default::default(),
            queue: arc_swap::ArcSwap::from_pointee(state.queue.clone()),
            approvals: Default::default(),
            shown_approval: Default::default(),
            shown_changed: tokio::sync::watch::Sender::new(0),
            takeover: Default::default(),
            view: arc_swap::ArcSwap::new(view),
            view_behind: Default::default(),
            header: arc_swap::ArcSwap::new(state.header.clone()),
            surface,
            progress: watch::Sender::new(Default::default()),
            turn_messages: watch::Sender::new(Default::default()),
            turn_listeners: Default::default(),
            agent_starts: Default::default(),
            wake_handoff: Default::default(),
            routine_starts: Default::default(),
            grants: Arc::new(mixdog_tools::policy::SessionGrants::of(deps.session_grants.clone(), id.as_str())),
            ctl_tx,
            context_unreadable: Default::default(),
            steer_cap: deps.limits.steer_queue,
            subscribers: Default::default(),
            closed: Default::default(),
            session_ended: Default::default(),
            turn_held: Default::default(),
            turn_pending: Default::default(),
            queue_holds_work: Default::default(),
            restored_queue: Default::default(),
            undo_blocking: Default::default(),
            ui_busy: Default::default(),
            compacting: Default::default(),
            live_rows: self.live_rows.clone(),
            stop_latches: self.stop_latches.clone(),
            #[cfg(any(test, feature = "test-support"))]
            start_fences: Default::default(),
            compaction_cancel: Default::default(),
            gated: Default::default(),
            deferring: Default::default(),
            starting_turns: Default::default(),
            notices: Default::default(),
            opened_for_use: std::sync::atomic::AtomicBool::new(opened_for_use),
            retention: Default::default(),
            stepped: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            unacked: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            handed: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            busy: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            retry_blocked: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            goal_pending: Default::default(),
            #[cfg(test)]
            ask_marked: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            prompt_timers: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            recovered: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            drafts_settled: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            jobs_settled: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            gate_holds: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            drain_passes: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            stop_ledger: Default::default(),
            #[cfg(any(test, feature = "test-support"))]
            prompt_marks: Arc::new(mixdog_rt::WriteMarks::new("the prompt history")),
            #[cfg(any(test, feature = "test-support"))]
            record_marks: Arc::new(mixdog_rt::WriteMarks::new("the thread's records")),
            _lifetime: self.residency.track_cell(),
        })
    }
}

/// The guarded header patch the resumed-tools refresh sends to its thread, cancelled with it.
fn resume_tools_patch(thread: &ThreadId, set: Value, unset: Value, expect: serde_json::Map<String, Value>, cancel: &CancellationToken) -> CoreRequest {
    let mut ctx = CallContext::internal("resume-tools");
    ctx.cancel = cancel.clone();
    CoreRequest {
        method: Method("thread/header/patch"),
        params: json!({
            "threadId": thread.as_str(),
            "set": set,
            "unset": unset,
            "expect": expect,
        }),
        op: None,
        ctx,
    }
}
