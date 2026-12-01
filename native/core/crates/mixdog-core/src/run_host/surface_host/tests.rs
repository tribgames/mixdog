use super::*;
use mixdog_core_session::session::thread_switches::WorkflowTarget;

/// `configuredOrchestrationMode(config)`, the reader the flip hands `SurfaceSources`: the stored
/// mode, `balanced` for none or an unknown one.
#[test]
fn the_configured_orchestration_mode_is_readable_from_the_host_crate() {
    use mixdog_core_config::workflow::ids::configured_orchestration_mode;
    let doc = |value: Value| value.as_object().expect("doc").clone();
    assert_eq!(configured_orchestration_mode(&doc(json!({}))), "balanced");
    assert_eq!(configured_orchestration_mode(&doc(json!({ "orchestrationMode": "swarm" }))), "swarm");
    assert_eq!(configured_orchestration_mode(&doc(json!({ "orchestrationMode": "bogus" }))), "balanced");
}

/// `leadRosterRevision` over the slices Node's recorder gave it (`create_goldens/lead.json`).
#[test]
fn the_roster_revision_is_nodes() {
    let golden: Value = serde_json::from_str(include_str!("../../../../mixdog-core-session/src/session/create_goldens/lead.json")).expect("golden");
    let text = |key: &str| golden["parts"][key].as_str().expect("slice").to_owned();
    let target = WorkflowTarget {
        summary: Value::Null,
        orchestration_mode: String::new(),
        pack_context: String::new(),
        orchestration_context: String::new(),
        agent_catalog_context: text("agentCatalogContext"),
        contact_catalog_context: text("contactCatalogContext"),
    };
    assert_eq!(golden["record"]["agentRosterRevision"], json!(roster_revision(&target)));
}

#[test]
fn a_leads_denials_are_the_callers_then_the_feature_gates_once_then_agent_and_react() {
    let header = json!({ "disallowedTools": ["a", "web_search"] }).as_object().expect("header").clone();
    let summary = json!({ "delegatesAgents": false });
    let feature = ["web_search".to_owned(), "git".to_owned()];
    assert_eq!(lead_denials(&header, &header, &summary, true, &feature), ["a", "web_search", "git", "agent", "react"]);
}

#[test]
fn denying_tools_records_them_and_drops_them_from_the_stored_lists() {
    let mut session = json!({ "tools": [{ "name": "a" }, { "name": "b" }], "deferredToolCatalog": [{ "name": "a" }] });
    deny_tools(&mut session, &["a".to_owned()]);
    assert_eq!(session["disallowedTools"], json!(["a"]));
    assert_eq!(session["tools"], json!([{ "name": "b" }]));
    assert_eq!(session["deferredToolCatalog"], json!([]));
}

#[test]
fn pushing_names_keeps_each_once_in_arrival_order() {
    let mut names = vec!["a".to_owned()];
    push_unique(&mut names, ["b".to_owned(), "a".to_owned(), "c".to_owned()]);
    assert_eq!(names, ["a", "b", "c"]);
}

mod unloading {
    use std::sync::Mutex;

    use mixdog_core_ports::ports::route::Route;
    use mixdog_core_ports::ports::threads::Section;
    use mixdog_core_session::session::agent_registry::Row;
    use mixdog_core_session::session::thread_switches::SurfaceFailure;
    use mixdog_mcp::hub::ScopeReleased;

    use super::*;

    struct Store(Mutex<Header>);

    #[async_trait]
    impl ThreadState for Store {
        async fn header(&self, _: &ThreadId) -> Result<Header, PortError> {
            Ok(self.0.lock().expect("store").clone())
        }
        async fn patch_header(&self, _: &ThreadId, _: Map<String, Value>, _: Vec<String>) -> Result<(), PortError> {
            unreachable!("the surface patches conditionally")
        }
        async fn patch_header_at(
            &self,
            thread: &ThreadId,
            at: &mixdog_core_ports::ports::threads::RunFence,
            expect: Map<String, Value>,
            set: Map<String, Value>,
            unset: Vec<String>,
        ) -> Result<mixdog_core_ports::ports::threads::FencedPatch, PortError> {
            mixdog_core_ports::ports::threads::patch_at_rest(self, thread, at, expect, set, unset).await
        }
        async fn patch_header_if(
            &self,
            _: &ThreadId,
            _: Map<String, Value>,
            set: Map<String, Value>,
            unset: Vec<String>,
        ) -> Result<Option<Map<String, Value>>, PortError> {
            let mut header = self.0.lock().expect("store");
            header.extend(set);
            for key in unset {
                header.shift_remove(&key);
            }
            Ok(None)
        }
        async fn store_header(
            &self,
            thread: &ThreadId,
            write: mixdog_core_ports::ports::threads::HeaderWrite,
        ) -> mixdog_core_ports::ports::threads::HeaderStored {
            mixdog_core_ports::ports::threads::HeaderStored::of_patch(self.patch_header(thread, write.set, write.unset).await)
        }
        fn log_identity(&self, _: &ThreadId) -> Option<String> {
            None
        }
        /// This fake holds nothing but the header it answers.
        async fn held_fields(
            &self,
            thread: &ThreadId,
            keys: &'static [&'static str],
        ) -> Result<serde_json::Map<String, serde_json::Value>, mixdog_tools::orch::util::PortError> {
            Ok(mixdog_core_ports::ports::threads::held_of(&self.header(thread).await?, keys))
        }
        async fn publish(&self, _: &ThreadId, _: Section) -> Result<(), PortError> {
            unreachable!("the surface publishes nothing")
        }
    }

    /// A store whose first header read waits: it tells `.1`'s sender it arrived, then waits for its receiver.
    struct HeldRead(Store, Mutex<Option<(tokio::sync::oneshot::Sender<()>, tokio::sync::oneshot::Receiver<()>)>>);

    #[async_trait]
    impl ThreadState for HeldRead {
        async fn header(&self, thread: &ThreadId) -> Result<Header, PortError> {
            let held = self.1.lock().expect("hold").take();
            if let Some((arrived, go)) = held {
                let _ = arrived.send(());
                let _ = go.await;
            }
            self.0.header(thread).await
        }
        async fn patch_header(&self, thread: &ThreadId, set: Map<String, Value>, unset: Vec<String>) -> Result<(), PortError> {
            self.0.patch_header(thread, set, unset).await
        }
        async fn patch_header_at(
            &self,
            thread: &ThreadId,
            at: &mixdog_core_ports::ports::threads::RunFence,
            expect: Map<String, Value>,
            set: Map<String, Value>,
            unset: Vec<String>,
        ) -> Result<mixdog_core_ports::ports::threads::FencedPatch, PortError> {
            mixdog_core_ports::ports::threads::patch_at_rest(self, thread, at, expect, set, unset).await
        }
        async fn patch_header_if(
            &self,
            thread: &ThreadId,
            expect: Map<String, Value>,
            set: Map<String, Value>,
            unset: Vec<String>,
        ) -> Result<Option<Map<String, Value>>, PortError> {
            self.0.patch_header_if(thread, expect, set, unset).await
        }
        async fn store_header(
            &self,
            thread: &ThreadId,
            write: mixdog_core_ports::ports::threads::HeaderWrite,
        ) -> mixdog_core_ports::ports::threads::HeaderStored {
            mixdog_core_ports::ports::threads::HeaderStored::of_patch(self.patch_header(thread, write.set, write.unset).await)
        }
        fn log_identity(&self, _: &ThreadId) -> Option<String> {
            None
        }
        /// This fake holds nothing but the header it answers.
        async fn held_fields(
            &self,
            thread: &ThreadId,
            keys: &'static [&'static str],
        ) -> Result<serde_json::Map<String, serde_json::Value>, mixdog_tools::orch::util::PortError> {
            Ok(mixdog_core_ports::ports::threads::held_of(&self.header(thread).await?, keys))
        }
        async fn publish(&self, thread: &ThreadId, section: Section) -> Result<(), PortError> {
            self.0.publish(thread, section).await
        }
    }

    struct Now;
    impl Clock for Now {
        fn now_ms(&self) -> i64 {
            1
        }
    }

    struct NoMcp;
    impl SessionMcp for NoMcp {
        fn tools(&self, _: Option<&str>, _: &std::path::Path) -> Vec<Arc<dyn Tool>> {
            Vec::new()
        }
    }

    struct NoSkills;
    #[async_trait]
    impl SkillsListed for NoSkills {
        async fn any_for(&self, _: &std::path::Path) -> Result<bool, String> {
            Ok(false)
        }
    }

    struct Scopes;
    #[async_trait]
    impl McpScopes for Scopes {
        async fn open(&self, _: &str, _: &str, _: &std::path::Path) -> Result<(), ScopeReleased> {
            Ok(())
        }
        fn start(&self, _: &str, _: &str, _: &std::path::Path) -> Result<(), ScopeReleased> {
            Ok(())
        }
        fn release(&self, _: &str) {}
        async fn open_runtime(&self, _: &std::path::Path) -> Result<String, ScopeReleased> {
            Ok(String::new())
        }
    }

    struct Routes;
    impl LiveRoute for Routes {
        fn route(&self, _: &ThreadId) -> Route {
            Route::new()
        }
        fn adopt_held(&self, _: &ThreadId, _: &Route) {}
    }

    struct NoGates;
    #[async_trait]
    impl FeatureDenied for NoGates {
        async fn denied(&self, _: Option<&Header>) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }
    }

    struct NoConnectors;
    #[async_trait]
    impl ConnectorPermissions for NoConnectors {
        fn needs_approval(&self, _: &str, _: &str) -> bool {
            false
        }
        fn disabled(&self, _: &str, _: &str) -> bool {
            false
        }
        fn project_disabled(&self, _: &ThreadId, _: &str) -> bool {
            false
        }
        async fn allow_always(&self, _: &str, _: &str) -> bool {
            false
        }
    }

    struct NoPrompt;
    #[async_trait]
    impl PromptRebuild for NoPrompt {
        async fn rebuild(&self, _: RebuildRequest) -> Result<SessionPrompt, String> {
            unreachable!("the thread has no prompt identity")
        }
    }

    struct NoHost;
    impl ToolSurfaceHost for NoHost {
        fn bridge_tools(&self) -> Vec<Value> {
            Vec::new()
        }
        fn mcp_server_instructions(&self, _: Option<&str>) -> Value {
            json!({})
        }
        fn defined(&self, _: &str) -> bool {
            true
        }
    }

    struct NoMessages;
    #[async_trait]
    impl ThreadMessages for NoMessages {
        async fn messages(&self, _: &ThreadId) -> Result<Vec<Value>, PortError> {
            Ok(Vec::new())
        }
    }

    struct NoneLive;
    impl LiveSessions for NoneLive {
        fn while_idle(&self, _session: &str, at: &mut dyn FnMut() -> bool) -> bool {
            at()
        }

        fn loaded(&self) -> Vec<String> {
            Vec::new()
        }
        fn header(&self, _: &str) -> Option<Row> {
            None
        }
        fn running(&self, _: &str) -> bool {
            false
        }
        fn has_live_work(&self, _: &str) -> bool {
            false
        }
        fn runtime_stage(&self, _: &str) -> Option<String> {
            None
        }
    }

    struct NoWorkflow;
    #[async_trait]
    impl WorkflowSurface for NoWorkflow {
        async fn target(&self, _: &Header, _: &str, _: Option<&str>) -> Result<WorkflowTarget, SurfaceFailure> {
            unreachable!("a conversation without an identity reads no workflow")
        }
        async fn live_denied_tools(&self, _: &Header, _: &Value) -> Result<Vec<String>, SurfaceFailure> {
            unreachable!("a conversation without an identity reads no workflow")
        }
        async fn internal_tools(&self, _: &Header) -> Result<Vec<Value>, SurfaceFailure> {
            unreachable!("a conversation without an identity reads no workflow")
        }
        async fn orchestration_instructions(&self, _: &str) -> Result<String, SurfaceFailure> {
            unreachable!("a conversation without an identity reads no workflow")
        }
    }

    fn host(header: Header) -> Arc<LeadSurfaceHost> {
        host_on(Arc::new(Store(Mutex::new(header))))
    }

    fn host_on(threads: Arc<dyn ThreadState>) -> Arc<LeadSurfaceHost> {
        host_with(threads, Arc::new(NoPrompt), Arc::new(NoWorkflow))
    }

    fn host_with(threads: Arc<dyn ThreadState>, prompt: Arc<dyn PromptRebuild>, workflow: Arc<dyn WorkflowSurface>) -> Arc<LeadSurfaceHost> {
        host_scoped(threads, prompt, workflow, Arc::new(Scopes))
    }

    fn host_scoped(
        threads: Arc<dyn ThreadState>,
        prompt: Arc<dyn PromptRebuild>,
        workflow: Arc<dyn WorkflowSurface>,
        scopes: Arc<dyn McpScopes>,
    ) -> Arc<LeadSurfaceHost> {
        let sources = SurfaceSources {
            mode: String::new(),
            pool: Vec::new(),
            agent_tools: HashSet::new(),
            mcp: Arc::new(NoMcp),
            scopes,
            cwd: PathBuf::new(),
            routes: Arc::new(Routes),
            feature_denied: Arc::new(NoGates),
            connectors: Arc::new(NoConnectors),
            orchestration_mode: Arc::new(String::new),
            hidden_agent: Arc::new(|_| false),
            prompt,
            skills: Arc::new(NoSkills),
            tool_host: Arc::new(NoHost),
            clock: Arc::new(Now),
            threads,
            messages: Arc::new(NoMessages),
            live: Arc::new(NoneLive),
            workflow,
            config_revision: Arc::new(|| 1),
            surface_generation: SurfaceGeneration::default(),
        };
        Arc::new(LeadSurfaceHost::new(sources).expect("an empty pool is accepted"))
    }

    fn held(host: &LeadSurfaceHost, thread: &ThreadId) -> (bool, bool) {
        let applied = host.applied.lock().expect("applied").contains_key(thread.as_str());
        let mcp = host.mcp_state.lock().expect("mcp_state").contains_key(thread.as_str());
        (applied, mcp)
    }

    #[tokio::test]
    async fn an_unloaded_thread_leaves_nothing_in_the_host_and_its_next_reconcile_runs_again() {
        let header = json!({ "tools": [] }).as_object().expect("header").clone();
        let host = host(header);
        let (gone, kept) = (ThreadId::from("gone"), ThreadId::from("kept"));
        for thread in [&gone, &kept] {
            host.reconcile(thread, true).await.expect("reconcile");
            assert_eq!(held(&host, thread), (true, true), "a reconcile leaves its keys");
        }

        host.unloaded(&gone);

        assert_eq!(held(&host, &gone), (false, false), "the unloaded thread keeps nothing");
        assert_eq!(held(&host, &kept), (true, true), "another thread keeps its keys");
        host.reconcile(&gone, true).await.expect("reconcile again");
        assert_eq!(held(&host, &gone), (true, true), "the next reconcile is not skipped as unchanged");
    }

    /// A scope whose first connect settles when `.0` is set.
    struct Connecting(Arc<std::sync::atomic::AtomicBool>);
    #[async_trait]
    impl McpScopes for Connecting {
        async fn open(&self, _: &str, _: &str, _: &std::path::Path) -> Result<(), ScopeReleased> {
            Ok(())
        }
        fn start(&self, _: &str, _: &str, _: &std::path::Path) -> Result<(), ScopeReleased> {
            Ok(())
        }
        fn first_connect_settled(&self, _: &str) -> bool {
            self.0.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn release(&self, _: &str) {}
        async fn open_runtime(&self, _: &std::path::Path) -> Result<String, ScopeReleased> {
            Ok(String::new())
        }
    }

    /// A conversation resumed while its servers are still connecting keeps its stored tools: a server that has not
    /// answered yet is not reported to the model as removed. Once the connect settled, one that is really gone is.
    #[tokio::test]
    async fn a_turn_start_during_the_first_connect_reports_no_tool_as_removed() {
        let tool = json!({ "name": "mcp__unity__ping", "description": "Ping.", "inputSchema": { "type": "object" } });
        let header = json!({ "tools": [], "mcpScopeId": "s", "deferredToolCatalog": [tool], "deferredMcpToolNames": ["mcp__unity__ping"] });
        let header = header.as_object().expect("header").clone();
        let store = Arc::new(Store(Mutex::new(header.clone())));
        let settled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let host = host_scoped(store.clone(), Arc::new(NoPrompt), Arc::new(NoWorkflow), Arc::new(Connecting(settled.clone())));
        let thread = ThreadId::from("t");
        let stored = || store.0.lock().expect("store").clone();

        host.reconcile(&thread, true).await.expect("the turn start");
        let during = stored();
        assert_eq!(during["deferredMcpToolNames"], json!(["mcp__unity__ping"]), "the tool is still the session's while the scope connects");
        assert!(during.get("pendingDeferredToolDelta").is_none(), "and nothing is reported as removed");

        settled.store(true, std::sync::atomic::Ordering::SeqCst);
        host.reconcile(&thread, true).await.expect("the turn start after the connect");
        let after = stored();
        assert_eq!(after["deferredMcpToolNames"], json!([]), "the server that did not connect is gone");
        let removed = after["pendingDeferredToolDelta"]["removed"].to_string();
        assert!(removed.contains("mcp__unity__ping"), "and is reported as removed: {removed}");
    }

    #[tokio::test]
    async fn a_reconcile_that_outlives_its_threads_unload_remembers_nothing_of_it() {
        let header = json!({ "tools": [] }).as_object().expect("header").clone();
        let (arrived_tx, arrived) = tokio::sync::oneshot::channel();
        let (go, go_rx) = tokio::sync::oneshot::channel();
        let host = host_on(Arc::new(HeldRead(Store(Mutex::new(header)), Mutex::new(Some((arrived_tx, go_rx))))));
        let thread = ThreadId::from("gone");
        let reconciling = {
            let (host, thread) = (host.clone(), thread.clone());
            tokio::spawn(async move { host.reconcile(&thread, true).await })
        };
        arrived.await.expect("the reconcile reads the header");

        host.unloaded(&thread);
        go.send(()).expect("the reconcile is waiting");
        reconciling.await.expect("the task").expect("reconcile");

        assert_eq!(held(&host, &thread), (false, false), "the reconcile of the load that is gone left nothing");
        assert!(host.working.lock().expect("working").is_empty(), "no work is counted once it ended");
        host.reconcile(&thread, true).await.expect("the next load reconciles");
        assert_eq!(held(&host, &thread), (true, true), "the next load's reconcile is remembered");
    }

    /// Composes the prompt whose core block is `.0`, whatever the thread.
    struct Composed(&'static str);
    #[async_trait]
    impl PromptRebuild for Composed {
        async fn rebuild(&self, _: RebuildRequest) -> Result<SessionPrompt, String> {
            let sections = OwnedSections::default();
            Ok(SessionPrompt {
                blocks: SystemBlocks {
                    base: Some("base".into()),
                    stable: Some("stable".into()),
                    core: Some(self.0.into()),
                    env: Some("env".into()),
                    ..SystemBlocks::default()
                },
                environment_tail: String::new(),
                prompt_identity: json!({}),
                prompt_settings: sections.record(),
                sections,
                response_language: Value::Null,
                profile_revision: String::new(),
            })
        }
    }

    struct PlainWorkflow;
    #[async_trait]
    impl WorkflowSurface for PlainWorkflow {
        async fn target(&self, _: &Header, _: &str, _: Option<&str>) -> Result<WorkflowTarget, SurfaceFailure> {
            Ok(WorkflowTarget {
                summary: Value::Null,
                orchestration_mode: String::new(),
                pack_context: String::new(),
                orchestration_context: String::new(),
                agent_catalog_context: String::new(),
                contact_catalog_context: String::new(),
            })
        }
        async fn live_denied_tools(&self, _: &Header, _: &Value) -> Result<Vec<String>, SurfaceFailure> {
            Ok(Vec::new())
        }
        async fn internal_tools(&self, _: &Header) -> Result<Vec<Value>, SurfaceFailure> {
            Ok(Vec::new())
        }
        async fn orchestration_instructions(&self, _: &str) -> Result<String, SurfaceFailure> {
            Ok(String::new())
        }
    }

    /// A conversation whose prompt sources moved since its prompt was written: `marks` over a warm cache (sent this
    /// instant under an hour's lifetime).
    fn compacted(marks: Value) -> Header {
        let mut header = json!({
            "id": "t", "provider": "anthropic-oauth", "model": "claude-opus-5-5", "tools": [], "promptIdentity": {},
            "bp3EnvSplit": true, "promptBase": "base", "promptStable": "stable", "bp3CoreContext": "old core", "promptEnv": "env",
            "promptSettings": OwnedSections::default().record(),
            "lastProviderSendAt": 1, "providerCacheOpts": { "cacheStrategy": { "messages": "1h" } },
        })
        .as_object()
        .expect("header")
        .clone();
        header.extend(marks.as_object().expect("marks").clone());
        header
    }

    fn prefix(header: &Header) -> (Vec<Value>, Option<Value>, Option<Value>) {
        (SystemBlocks::from_header(header).node_messages(), header.get("tools").cloned(), header.get("transcriptEpoch").cloned())
    }

    /// A running turn's compaction is stored with its fold marked owed. The fold the turn takes next rebuilds the prompt,
    /// clears the mark and leaves no other; the turn start after it, which would fold a compaction still marked, moves
    /// nothing: the prefix the compaction's request wrote stands. A fold asked for again answers the prompt as stored,
    /// so a run that holds an older one takes it.
    #[tokio::test]
    async fn a_compactions_fold_clears_its_mark_and_the_next_turn_start_moves_nothing() {
        let store = Arc::new(Store(Mutex::new(compacted(json!({ "compactionFoldPending": true })))));
        let host = host_with(store.clone(), Arc::new(Composed("new core")), Arc::new(PlainWorkflow));
        let thread = ThreadId::from("t");
        let stored = || store.0.lock().expect("store").clone();

        let folded = host.fold_compacted(&thread).await.expect("the fold").expect("a thread whose prompt is rebuilt");
        assert_eq!(folded["bp3CoreContext"], "new core");
        let after = stored();
        assert_eq!(after["bp3CoreContext"], "new core");
        for mark in
            ["compactionFoldPending", "promptFoldPending", "thinkingRebindPending", "pendingCacheBreakIntent", "promptSettingsTold", "promptSettingsNotice"]
        {
            assert!(after.get(mark).is_none(), "{mark} survives the fold that applied it");
        }

        host.reconcile(&thread, true).await.expect("the next turn start");
        let next = stored();
        assert_eq!(prefix(&next), prefix(&after), "the next turn's first request leads with what the compaction's request wrote");
        assert!(next.get("thinkingRebindPending").is_none(), "and rebinds nothing");

        let again = host.fold_compacted(&thread).await.expect("a second fold").expect("the prompt as it stands");
        assert_eq!(again["bp3CoreContext"], "new core", "a prompt already folded is answered, not withheld");
        assert_eq!(prefix(&stored()), prefix(&after), "and moves nothing");
    }

    /// A compaction whose fold never ran (its turn failed at the fold, the process stopped between the two writes, or it
    /// was made outside a turn) is in the store with its mark. The next turn start folds it over a warm cache, owes the
    /// stored rows their rebind, and the turn start after that moves nothing.
    #[tokio::test]
    async fn a_compaction_whose_fold_never_ran_is_folded_once_by_the_next_turn_start() {
        let unfolded = [
            json!({ "compactionFoldPending": true }),
            json!({ "compactionFoldPending": true, "promptFoldPending": true, "pendingCacheBreakIntent": "manual_compaction" }),
        ];
        for marks in unfolded {
            let store = Arc::new(Store(Mutex::new(compacted(marks.clone()))));
            let host = host_with(store.clone(), Arc::new(Composed("new core")), Arc::new(PlainWorkflow));
            let thread = ThreadId::from("t");
            let stored = || store.0.lock().expect("store").clone();

            host.reconcile(&thread, true).await.expect("the turn start");
            let after = stored();
            assert_eq!(after["bp3CoreContext"], "new core", "{marks}");
            assert!(after.get("compactionFoldPending").is_none() && after.get("promptFoldPending").is_none(), "{marks}");
            assert_eq!(after["thinkingRebindPending"], true, "{marks}: the stored rows are rebound by the turn that starts on the moved prefix");

            host.reconcile(&thread, true).await.expect("the turn start after it");
            assert_eq!(prefix(&stored()), prefix(&after), "{marks}: folded once");
        }
    }

    /// The configured selection is the "configured" pack in Solo (`none`); a thread names its own. `.0` holds each
    /// mode's instructions, which a test edits.
    struct Modes(Mutex<HashMap<&'static str, &'static str>>);
    #[async_trait]
    impl WorkflowSurface for Modes {
        async fn target(&self, _: &Header, workflow_id: &str, mode: Option<&str>) -> Result<WorkflowTarget, SurfaceFailure> {
            let workflow = if workflow_id.is_empty() { "configured" } else { workflow_id };
            let mode = mode.unwrap_or("none");
            Ok(WorkflowTarget {
                summary: json!({ "id": workflow, "name": workflow }),
                orchestration_mode: mode.to_owned(),
                pack_context: format!("# Workflow: {workflow}"),
                orchestration_context: self.0.lock().expect("modes")[mode].to_owned(),
                agent_catalog_context: String::new(),
                contact_catalog_context: String::new(),
            })
        }
        async fn live_denied_tools(&self, _: &Header, _: &Value) -> Result<Vec<String>, SurfaceFailure> {
            Ok(Vec::new())
        }
        async fn internal_tools(&self, _: &Header) -> Result<Vec<Value>, SurfaceFailure> {
            Ok(Vec::new())
        }
        async fn orchestration_instructions(&self, _: &str) -> Result<String, SurfaceFailure> {
            Ok(String::new())
        }
    }

    fn target_sections(target: &WorkflowTarget) -> OwnedSections {
        OwnedSections {
            workflow: target.pack_context.clone(),
            workflow_id: target.summary["id"].as_str().unwrap_or_default().to_owned(),
            orchestration: target.orchestration_context.clone(),
            orchestration_mode: target.orchestration_mode.clone(),
            ..OwnedSections::default()
        }
    }

    /// Composes the sections of the workflow target it is asked for, over the blocks [`compacted`] stores.
    struct FromTarget;
    #[async_trait]
    impl PromptRebuild for FromTarget {
        async fn rebuild(&self, request: RebuildRequest) -> Result<SessionPrompt, String> {
            let sections = target_sections(&request.target);
            Ok(SessionPrompt {
                blocks: SystemBlocks {
                    base: Some("base".into()),
                    stable: Some("stable".into()),
                    core: Some("old core".into()),
                    env: Some("env".into()),
                    ..SystemBlocks::default()
                },
                environment_tail: String::new(),
                prompt_identity: json!({}),
                prompt_settings: sections.record(),
                sections,
                response_language: Value::Null,
                profile_revision: String::new(),
            })
        }
    }

    /// A conversation pinned to its own workflow and orchestration mode is told what its next fold presents: a turn start
    /// where nothing of its own moved carries no settings notice although the configured workflow and mode differ, an
    /// edit of the configured mode's instructions is not told to it, and an edit of its own mode's is. A switch of its
    /// workflow is told by the switch's reminder alone.
    #[tokio::test]
    async fn a_conversations_settings_notice_follows_its_own_workflow_and_mode() {
        let modes = Arc::new(Modes(Mutex::new(HashMap::from([("none", "# Solo\nWork alone."), ("swarm", "# Swarm\nDelegate.")]))));
        let presented = target_sections(&modes.target(&Header::new(), "pinned", Some("swarm")).await.expect("target")).record();
        let header = compacted(json!({ "workflow": { "id": "pinned" }, "orchestrationMode": "swarm", "promptSettings": presented }));
        let store = Arc::new(Store(Mutex::new(header)));
        let host = host_with(store.clone(), Arc::new(FromTarget), modes.clone());
        let thread = ThreadId::from("t");
        let carried = || mixdog_core_prompt::prompt::notice::snapshot_pending(&store.0.lock().expect("store")).map(|(_, content)| content);

        host.reconcile(&thread, true).await.expect("a turn start");
        assert_eq!(carried(), None, "nothing of the conversation's own settings moved");

        modes.0.lock().expect("modes").insert("none", "# Solo\nWork alone, always.");
        host.reconcile(&thread, true).await.expect("the turn start after the configured mode's instructions were edited");
        assert_eq!(carried(), None, "the configured mode is not the conversation's");

        modes.0.lock().expect("modes").insert("swarm", "# Swarm\nDelegate every scope.");
        host.reconcile(&thread, true).await.expect("the turn start after its own mode's instructions were edited");
        let told = carried().expect("its own mode's edit is told");
        assert!(told.contains("The Swarm orchestration mode instructions were edited") && told.contains("+ Delegate every scope."), "{told}");

        let mut header = store.0.lock().expect("store").clone();
        let revision = mixdog_core_prompt::prompt::notice::snapshot_pending(&header).expect("the edit's notice").0;
        mixdog_core_prompt::prompt::notice::acknowledge_pending(&mut header, revision);
        let facts = mixdog_core_session::session::thread_switches::Facts { now: 1, in_flight: false, conversation: true };
        mixdog_core_session::session::thread_switches::switch_workflow(&mut header, &facts, &*modes, "other")
            .await
            .expect("the session's workflow switches")
            .expect("a conversation switches at once");
        *store.0.lock().expect("store") = header;
        host.reconcile(&thread, true).await.expect("the turn start after the session's workflow switched");
        let stored = store.0.lock().expect("store").clone();
        assert!(mixdog_core_session::session::reminders::workflow_notice(&stored).is_some(), "the switch's reminder is carried");
        assert_eq!(carried(), None, "and no settings notice tells the switch again");
    }

    /// Without a compaction's mark the same conversation keeps its prompt at a warm turn start, whatever moved.
    #[tokio::test]
    async fn a_warm_turn_start_with_no_fold_owed_keeps_its_prompt() {
        let store = Arc::new(Store(Mutex::new(compacted(json!({})))));
        let host = host_with(store.clone(), Arc::new(Composed("new core")), Arc::new(PlainWorkflow));
        host.reconcile(&ThreadId::from("t"), true).await.expect("a warm turn start");
        assert_eq!(store.0.lock().expect("store")["bp3CoreContext"], "old core");
    }

    #[tokio::test]
    async fn a_seeded_thread_that_is_abandoned_leaves_nothing_in_the_host() {
        let header = json!({ "tools": [] }).as_object().expect("header").clone();
        let host = host(header);
        let (abandoned, kept) = (ThreadId::from("abandoned"), ThreadId::from("kept"));
        for thread in [&abandoned, &kept] {
            host.reconcile(thread, true).await.expect("reconcile");
        }

        host.abandon(&abandoned);

        assert_eq!(held(&host, &abandoned), (false, false), "the thread that was never created keeps nothing");
        assert_eq!(held(&host, &kept), (true, true), "another thread keeps its keys");
    }
}
