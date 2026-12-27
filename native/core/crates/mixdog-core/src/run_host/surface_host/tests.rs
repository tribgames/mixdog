use super::*;
use mixdog_core_session::session::thread_switches::WorkflowTarget;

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

mod unloading {
    mod held_list;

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
        fn start_runtime(&self, _: &std::path::Path) -> Result<String, ScopeReleased> {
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
        host_over(threads, prompt, workflow, scopes, Arc::new(NoHost))
    }

    fn host_over(
        threads: Arc<dyn ThreadState>,
        prompt: Arc<dyn PromptRebuild>,
        workflow: Arc<dyn WorkflowSurface>,
        scopes: Arc<dyn McpScopes>,
        tool_host: Arc<dyn ToolSurfaceHost>,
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
            tool_host,
            clock: Arc::new(Now),
            sent_prefix: Arc::new(crate::run_host::sent_list::ByLastSend(Arc::new(Now))),
            threads,
            messages: Arc::new(NoMessages),
            live: Arc::new(NoneLive),
            workflow,
            config_revision: Arc::new(|| 1),
            surface_generation: SurfaceGeneration::default(),
        };
        Arc::new(LeadSurfaceHost::new(sources).expect("an empty pool is accepted"))
    }

    /// This build's registry: `git` retired in 1.5.6, `worktree` took its managed worktrees (an agent's session holds the
    /// worker's definition of it).
    struct Current;
    impl ToolSurfaceHost for Current {
        fn bridge_tools(&self) -> Vec<Value> {
            Vec::new()
        }
        fn mcp_server_instructions(&self, _: Option<&str>) -> Value {
            json!({})
        }
        fn defined(&self, name: &str) -> bool {
            name != "git"
        }
        fn definition(&self, name: &str, agent_owned: bool) -> Option<Value> {
            (name == "worktree").then(|| worktree_entry(agent_owned))
        }
    }

    fn worktree_entry(agent_owned: bool) -> Value {
        let description = if agent_owned { "List worktrees or snapshot a commit." } else { "Manage worktrees." };
        json!({ "name": "worktree", "description": description, "inputSchema": { "type": "object" }, "annotations": { "destructiveHint": true } })
    }

    fn entry(name: &str) -> Value {
        json!({ "name": name, "description": format!("{name}."), "inputSchema": { "type": "object" } })
    }

    /// A conversation 1.5.5 stored on a native route: `git` (as that release shipped it) eager and in its catalog and name
    /// lists, its prompt's deferred roster rendered (`deferredToolBp2Applied`), no `worktree` anywhere.
    fn stored_1_5_5(owner: &str) -> Header {
        let git: Value = serde_json::from_str(include_str!("../testdata/git-tool-1.5.5.json")).expect("the 1.5.5 git definition");
        let held = vec![entry("read"), git.clone(), entry("shell"), entry("load_tool"), entry("computer")];
        let mut session = json!({
            "id": "t", "owner": owner, "provider": "openai-oauth", "model": "m", "toolSpec": "full", "tools": held,
            "messages": [{ "role": "system", "content": "rules" }, { "role": "system", "content": "skills" }],
        });
        let tools = crate::run_host::tool_surface::ToolSurface { host: &NoHost, clock: &Now };
        tools.apply(&mut session, "lead", &[], &crate::run_host::tool_surface::ApplyOptions::default());
        if !names(session.as_object().expect("session"), "tools").contains(&"git".to_owned()) {
            session["tools"].as_array_mut().expect("tools").insert(1, git);
        }
        for key in ["deferredSelectedTools", "deferredCallableTools", "deferredDefaultTools"] {
            session[key].as_array_mut().expect("names").push(json!("git"));
        }
        let mut header = session.as_object().expect("session").clone();
        let messages = header.shift_remove("messages").expect("messages");
        header.insert("bp3EnvSplit".into(), json!(true));
        header.insert("promptBase".into(), messages[0]["content"].clone());
        header.insert("promptStable".into(), messages[1]["content"].clone());
        assert_eq!(header["deferredToolBp2Applied"], true, "the stored prompt carries its roster");
        assert!(!prompt_text(&header).contains("\n- worktree"));
        header
    }

    fn names(session: &Header, key: &str) -> Vec<String> {
        session
            .get(key)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|entry| entry.get("name").unwrap_or(entry).as_str().unwrap_or_default().to_owned())
            .collect()
    }

    fn prompt_text(header: &Header) -> String {
        SystemBlocks::from_header(header).node_messages().iter().filter_map(|message| message["content"].as_str()).collect::<Vec<_>>().join("\n")
    }

    fn with_change(mut header: Header, change: HeaderChange) -> Header {
        for key in change.unset {
            header.shift_remove(&key);
        }
        header.extend(change.set);
        header
    }

    /// What the model is sent after `git` was retired: no `git` in any list or in the prompt's roster, `worktree` catalogued
    /// and listed there (never eager), and the moved surface marked as a migration.
    fn assert_traded(case: &str, after: &Header) {
        for key in ["tools", "deferredToolCatalog", "deferredSelectedTools", "deferredDiscoveredTools", "deferredCallableTools", "deferredDefaultTools"] {
            assert!(!names(after, key).iter().any(|name| name == "git"), "{case}: {key} {:?}", after.get(key));
        }
        assert!(!names(after, "tools").contains(&"worktree".to_owned()), "{case}: worktree is never eager");
        assert!(names(after, "deferredToolCatalog").contains(&"worktree".to_owned()), "{case}: worktree is catalogued");
        let prompt = prompt_text(after);
        assert!(prompt.contains("\n- worktree") && !prompt.contains("\n- git"), "{case}: the roster the model is sent: {prompt}");
        assert!(after.get("pendingCacheBreakIntent").is_some(), "{case}: the moved prefix is a migration");
    }

    #[tokio::test]
    async fn only_an_agent_keeps_its_stored_surface_mode_on_resume_and_empty_reconcile() {
        for (owner, stored, expected) in [("agent", Some("full"), "full"), ("agent", None, "lead"), ("cli", Some("full"), "lead")] {
            let mut header = json!({
                "owner": owner, "provider": "openai-oauth", "model": "m", "toolSpec": "full", "tools": [entry("read"), entry("shell")],
                "bp3EnvSplit": true, "promptBase": "rules", "promptStable": "skills",
            })
            .as_object()
            .unwrap()
            .clone();
            if let Some(mode) = stored {
                header.insert("deferredSurfaceMode".into(), json!(mode));
            }
            let host = host_with(Arc::new(Store(Mutex::new(header.clone()))), Arc::new(NoPrompt), Arc::new(PlainWorkflow));
            let restored = host.restored(&header).await.expect("resume");
            let (change, _) = host.empty_surface_change(&ThreadId::from("t"), &header, None).await.expect("empty reconcile");
            let settled = with_change(header, change);
            for after in [&restored, &settled] {
                assert_eq!(after["deferredSurfaceMode"], expected, "{owner} {stored:?}");
            }
            // A resumed thread seeded before the loading stamp keeps its mode's eager set: `shell` only in the lead mode.
            assert!(restored.get("toolLoadingOverrides").is_none(), "{owner} {stored:?}: a resume never stamps");
            assert_eq!(names(&restored, "tools").contains(&"shell".to_owned()), expected == "lead", "{owner} {stored:?}");
            // An empty thread has sent nothing: it is stamped and takes its class's set, which holds `shell` for both classes.
            assert_eq!(settled["toolLoadingOverrides"], json!({}), "{owner} {stored:?}");
            assert!(names(&settled, "tools").contains(&"shell".to_owned()), "{owner} {stored:?}");
        }
    }

    /// An agent's conversation resumed on the route it was on keeps its exposure; the `git` its stored header holds is still
    /// traded on that resume, before any step drops it: the prompt it is sent lists `worktree` in its place.
    #[tokio::test]
    async fn a_resumed_agent_conversation_on_its_route_is_sent_the_worktree_roster() {
        let header = stored_1_5_5("agent");
        let host = host_over(Arc::new(Store(Mutex::new(header.clone()))), Arc::new(NoPrompt), Arc::new(PlainWorkflow), Arc::new(Scopes), Arc::new(Current));
        let surface = crate::run_host::tool_surface::ToolSurface { host: &Current, clock: &Now };
        let resolved = json!([entry("read"), entry("shell"), entry("load_tool"), entry("computer"), worktree_entry(true)]);
        let prepared = crate::run_host::route_surface::PreparedTools { tools: resolved, tool_spec: json!("full") };
        let change = crate::run_host::route_surface::resumed_change(&surface, host.as_ref(), &header, &header, Some(prepared), false, false)
            .await
            .expect("the surface is restored");
        assert_traded("agent resume", &with_change(header, change));
    }

    struct FailingRestore;
    #[async_trait]
    impl crate::run_host::route_surface::ResumedSurface for FailingRestore {
        async fn restored(&self, _: &Header) -> Result<Header, String> {
            Err("the workflow's tools could not be read".to_owned())
        }
    }

    /// A resume whose tools could not be resolved (the skill listing failed) or whose surface could not be restored keeps the
    /// stored surface, but never the retired `git`: `worktree` is offered at once. A conversation no resume repaired yet is
    /// given `worktree` by its next cold fold.
    #[tokio::test]
    async fn a_resume_that_keeps_the_stored_surface_still_trades_git_and_the_cold_fold_catalogues_worktree() {
        let surface = crate::run_host::tool_surface::ToolSurface { host: &Current, clock: &Now };
        for owner in ["cli", "agent"] {
            let header = stored_1_5_5(owner);
            let resolved = json!([entry("read"), entry("shell"), entry("load_tool"), entry("computer"), worktree_entry(owner == "agent")]);
            let prepared = crate::run_host::route_surface::PreparedTools { tools: resolved, tool_spec: json!("full") };
            for (case, prepared) in [("tools unresolved", None), ("restore failed", Some(prepared))] {
                let kept = crate::run_host::route_surface::resumed_change(&surface, &FailingRestore, &header, &header, prepared, false, false)
                    .await
                    .expect_err("the stored surface is kept");
                let after = with_change(header.clone(), kept);
                assert_traded(&format!("{owner} {case}"), &after);
                let catalogued = after["deferredToolCatalog"].as_array().expect("catalog").iter().find(|tool| tool["name"] == "worktree").cloned();
                assert_eq!(catalogued, Some(worktree_entry(owner == "agent")), "{owner} {case}: the owner's definition");
            }
        }

        let mut header = stored_1_5_5("cli");
        header.extend(json!({ "promptIdentity": {}, "compactionFoldPending": true }).as_object().expect("marks").clone());
        let store = Arc::new(Store(Mutex::new(header)));
        let host = host_over(store.clone(), Arc::new(Composed("core")), Arc::new(PlainWorkflow), Arc::new(Scopes), Arc::new(Current));
        host.fold_compacted(&ThreadId::from("t")).await.expect("the fold").expect("a thread whose prompt is rebuilt");
        let after = store.0.lock().expect("store").clone();
        assert!(!names(&after, "tools").contains(&"git".to_owned()) && !names(&after, "deferredToolCatalog").contains(&"git".to_owned()), "cold fold");
        assert!(names(&after, "deferredToolCatalog").contains(&"worktree".to_owned()), "the cold fold catalogues worktree");
        let prompt = prompt_text(&after);
        assert!(prompt.contains("\n- worktree") && !prompt.contains("\n- git"), "the folded roster: {prompt}");
    }

    /// This build's registry: `git` retired with `worktree` its successor, `github` retired with none (`gh` runs in the shell),
    /// and the `shell` and `web_fetch` text rewritten to say so.
    struct WithoutGithub;
    impl ToolSurfaceHost for WithoutGithub {
        fn bridge_tools(&self) -> Vec<Value> {
            Vec::new()
        }
        fn mcp_server_instructions(&self, _: Option<&str>) -> Value {
            json!({})
        }
        fn defined(&self, name: &str) -> bool {
            !matches!(name, "git" | "github")
        }
        fn definition(&self, name: &str, agent_owned: bool) -> Option<Value> {
            match name {
                "worktree" => Some(worktree_entry(agent_owned)),
                "shell" | "web_fetch" => Some(current_entry(name)),
                _ => None,
            }
        }
    }

    fn current_entry(name: &str) -> Value {
        json!({ "name": name, "description": format!("{name}: use gh for GitHub."), "inputSchema": { "type": "object" } })
    }

    /// A conversation an earlier release stored holding `github` deferred: in its catalog and the prompt's roster, discovered,
    /// loaded by a skill and still owed to the model as an added and as a removed tool (beside a server's tool that left); `shell` and `web_fetch` with that release's text; `git`
    /// (as 1.5.5 shipped it) eager too when `with_git`; the tools of `allowed` alone when it names a headless allowlist.
    fn stored_with_github(owner: &str, with_git: bool, allowed: Option<&[&str]>) -> Header {
        let git: Value = serde_json::from_str(include_str!("../testdata/git-tool-1.5.5.json")).expect("the 1.5.5 git definition");
        let github = json!({ "name": "github", "description": "GitHub repositories, issues and pull requests.", "inputSchema": { "type": "object" } });
        let mut held = vec![entry("read"), entry("shell"), entry("load_tool"), entry("computer"), entry("web_fetch"), github.clone()];
        if with_git {
            held.push(git.clone());
        }
        held.retain(|tool| allowed.is_none_or(|allowed| allowed.contains(&tool["name"].as_str().expect("name"))));
        let mut session = json!({
            "id": "t", "owner": owner, "provider": "openai-oauth", "model": "m", "toolSpec": "full", "tools": held,
            "messages": [{ "role": "system", "content": "rules" }, { "role": "system", "content": "skills" }],
        });
        if let Some(allowed) = allowed {
            session["schemaAllowedTools"] = json!(allowed);
            session["toolProfile"] = json!("headless");
        }
        let tools = crate::run_host::tool_surface::ToolSurface { host: &NoHost, clock: &Now };
        tools.apply(&mut session, "lead", &[], &crate::run_host::tool_surface::ApplyOptions::default());
        if with_git && !names(session.as_object().expect("session"), "tools").contains(&"git".to_owned()) {
            session["tools"].as_array_mut().expect("tools").insert(1, git);
        }
        session["deferredDiscoveredTools"].as_array_mut().expect("names").push(json!("github"));
        session["skillLoadedTools"] = json!(["github"]);
        session["pendingDeferredToolDelta"] = json!({ "revision": 2, "added": [github], "removed": ["github", "mcp__srv__gone"] });
        let mut header = session.as_object().expect("session").clone();
        let messages = header.shift_remove("messages").expect("messages");
        header.insert("bp3EnvSplit".into(), json!(true));
        header.insert("promptBase".into(), messages[0]["content"].clone());
        header.insert("promptStable".into(), messages[1]["content"].clone());
        assert!(prompt_text(&header).contains("\n- github"), "the stored roster lists github");
        assert!(names(&header, "deferredToolCatalog").contains(&"github".to_owned()));
        header
    }

    /// What the model is sent once `github` is retired: no `github` (nor `git`) in any list, the owed delta or the prompt's
    /// roster, the stored `shell` and `web_fetch` text refreshed, and the moved surface marked as a migration.
    fn assert_github_gone(case: &str, after: &Header) {
        for key in [
            "tools",
            "deferredToolCatalog",
            "deferredLateToolCatalog",
            "deferredSelectedTools",
            "deferredDiscoveredTools",
            "deferredCallableTools",
            "deferredDefaultTools",
            "deferredAnnouncedTools",
            "nativeDeferredDiscovery",
            "skillLoadedTools",
            "schemaAllowedTools",
        ] {
            assert!(!names(after, key).iter().any(|name| name == "github" || name == "git"), "{case}: {key} {:?}", after.get(key));
        }
        assert!(!after.get("pendingDeferredToolDelta").is_some_and(|delta| delta.to_string().contains("github")), "{case}: the owed delta");
        let prompt = prompt_text(after);
        assert!(!prompt.contains("\n- git"), "{case}: the roster the model is sent: {prompt}");
        for key in ["tools", "deferredToolCatalog", "deferredLateToolCatalog"] {
            for tool in after.get(key).and_then(Value::as_array).into_iter().flatten() {
                if let Some(name @ ("shell" | "web_fetch")) = tool["name"].as_str() {
                    assert_eq!(tool["description"], current_entry(name)["description"], "{case}: {key} {name}");
                }
            }
        }
        assert!(after.get("pendingCacheBreakIntent").is_some(), "{case}: the moved prefix is a migration");
    }

    /// A conversation that held `github`, with or without `git`, of a Lead or an agent, loses it on the resume on its own route
    /// (which keeps any other retired definition for the cold fold), and when the resume could not resolve its tools or restore
    /// its surface: the retired tool leaves at once, nothing takes its place, and `worktree` comes only where `git` was.
    #[tokio::test]
    async fn a_resumed_conversation_that_held_github_loses_it_on_every_resume_path() {
        let surface = crate::run_host::tool_surface::ToolSurface { host: &WithoutGithub, clock: &Now };
        for owner in ["cli", "agent"] {
            for with_git in [false, true] {
                let header = stored_with_github(owner, with_git, None);
                assert!(surface.retires_at_once(&Value::Object(header.clone())), "{owner} git={with_git}");
                let store = Arc::new(Store(Mutex::new(header.clone())));
                let host = host_over(store, Arc::new(NoPrompt), Arc::new(PlainWorkflow), Arc::new(Scopes), Arc::new(WithoutGithub));
                let resolved = || {
                    let mut tools = vec![entry("read"), current_entry("shell"), entry("load_tool"), entry("computer"), current_entry("web_fetch")];
                    tools.push(worktree_entry(owner == "agent"));
                    crate::run_host::route_surface::PreparedTools { tools: Value::Array(tools), tool_spec: json!("full") }
                };
                let restored = crate::run_host::route_surface::resumed_change(&surface, host.as_ref(), &header, &header, Some(resolved()), false, false)
                    .await
                    .expect("the surface is restored");
                let failed = [("tools unresolved", None), ("restore failed", Some(resolved()))];
                let mut cases = vec![("resumed".to_owned(), with_change(header.clone(), restored))];
                for (case, prepared) in failed {
                    let kept = crate::run_host::route_surface::resumed_change(&surface, &FailingRestore, &header, &header, prepared, false, false)
                        .await
                        .expect_err("the stored surface is kept");
                    cases.push((case.to_owned(), with_change(header.clone(), kept)));
                }
                let mut stored: Vec<String> = names(&header, "deferredToolCatalog").into_iter().filter(|name| name != "github" && name != "git").collect();
                if with_git {
                    stored.push("worktree".to_owned());
                }
                stored.sort();
                for (case, after) in cases {
                    let case = format!("{owner} git={with_git} {case}");
                    assert_github_gone(&case, &after);
                    assert_eq!(after["pendingDeferredToolDelta"]["removed"], json!(["mcp__srv__gone"]), "{case}: a server's tool is still announced gone");
                    assert!(names(&after, "tools").contains(&"shell".to_owned()), "{case}: the shell stays");
                    assert!(!with_git || names(&after, "deferredToolCatalog").contains(&"worktree".to_owned()), "{case}: git's successor");
                    if !case.ends_with("resumed") {
                        // The stored surface less the retired tools: nothing takes `github`'s place.
                        let mut catalog = names(&after, "deferredToolCatalog");
                        catalog.sort();
                        assert_eq!(catalog, stored, "{case}");
                    }
                }
            }
        }
    }

    /// An allowlist that named `github` loses that entry and gains no `shell`; one that named only `github` is left an empty
    /// list, which allows nothing (never every tool); a denial of `github` stays, harmless.
    #[tokio::test]
    async fn an_allowlist_that_named_github_loses_it_and_gains_nothing() {
        let surface = crate::run_host::tool_surface::ToolSurface { host: &WithoutGithub, clock: &Now };
        for (allowed, kept) in [(&["read", "github"][..], &["read"][..]), (&["github"][..], &[][..])] {
            let header = stored_with_github("cli", false, Some(allowed));
            let carried = crate::run_host::route_surface::carried_allowance(&surface, &header);
            let store = Arc::new(Store(Mutex::new(header.clone())));
            let host = host_over(store, Arc::new(NoPrompt), Arc::new(PlainWorkflow), Arc::new(Scopes), Arc::new(WithoutGithub));
            let resolved: Vec<Value> = kept.iter().map(|name| entry(name)).collect();
            let prepared = crate::run_host::route_surface::PreparedTools { tools: Value::Array(resolved), tool_spec: json!("full") };
            let change = crate::run_host::route_surface::resumed_change(&surface, host.as_ref(), &header, &carried, Some(prepared), false, false)
                .await
                .expect("the surface is restored");
            let after = with_change(header.clone(), change);
            let case = format!("{allowed:?}");
            assert_github_gone(&case, &after);
            assert_eq!(after["schemaAllowedTools"], json!(kept), "{case}: still a list");
            assert!(!surface.pool_tool_names(&Value::Object(after.clone())).contains(&"shell".to_owned()), "{case}");
            let policy = mixdog_tools::policy::SessionSurface::from_header(&after, Vec::new());
            for refused in ["shell", "github", "web_fetch"] {
                let denial = policy.refusal(refused, None).unwrap_or_else(|| panic!("{case}: {refused} is refused"));
                assert_eq!(denial.code, mixdog_core_api::domain::tool::ToolErrorCode::DeniedByPolicy { rule: "schema-allowlist".into() }, "{case}: {refused}");
            }
        }

        let mut header = stored_with_github("cli", false, None);
        header.insert("disallowedTools".into(), json!(["github"]));
        let store = Arc::new(Store(Mutex::new(header.clone())));
        let host = host_over(store, Arc::new(NoPrompt), Arc::new(PlainWorkflow), Arc::new(Scopes), Arc::new(WithoutGithub));
        let prepared = crate::run_host::route_surface::PreparedTools { tools: json!([entry("read"), current_entry("shell")]), tool_spec: json!("full") };
        let change = crate::run_host::route_surface::resumed_change(&surface, host.as_ref(), &header, &header, Some(prepared), false, false)
            .await
            .expect("the surface is restored");
        let after = with_change(header, change);
        assert_eq!(after["disallowedTools"], json!(["github"]), "the denial stays");
        assert!(names(&after, "tools").contains(&"shell".to_owned()), "and denies nothing else");
    }

    fn held(host: &LeadSurfaceHost, thread: &ThreadId) -> (bool, bool) {
        let applied = host.applied.lock().expect("applied").contains_key(thread.as_str());
        let mcp = host.mcp_state.lock().expect("mcp_state").contains_key(thread.as_str());
        (applied, mcp)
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
        fn start_runtime(&self, _: &std::path::Path) -> Result<String, ScopeReleased> {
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
                has_project_instructions: false,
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

    struct StubBuiltinTool(mixdog_core_api::domain::tool::ToolSpec);

    #[async_trait]
    impl Tool for StubBuiltinTool {
        fn spec(&self) -> &mixdog_core_api::domain::tool::ToolSpec {
            &self.0
        }
        fn agent_spec(&self) -> Option<&mixdog_core_api::domain::tool::ToolSpec> {
            Some(&self.0)
        }
        async fn call(&self, _: &mixdog_core_api::domain::tool::ToolContext, _: Value) -> mixdog_core_api::domain::tool::ToolOutcome {
            unreachable!("stub tool is not called")
        }
    }

    fn stub_tool(name: &str) -> Arc<dyn Tool> {
        Arc::new(StubBuiltinTool(mixdog_core_api::domain::tool::ToolSpec {
            name: name.into(),
            title: None,
            trigger: None,
            public: true,
            aliases: Vec::new(),
            description: format!("{name}."),
            input_schema: json!({ "type": "object", "properties": {} }),
            annotations: mixdog_core_api::domain::tool::ToolAnnotations {
                read_only_hint: Some(true),
                ..mixdog_core_api::domain::tool::ToolAnnotations::default()
            },
            parallel_safe: true,
            exclusive_with: Vec::new(),
        }))
    }

    struct ScriptedGates {
        current: Mutex<GateSnapshot>,
        snapshot_calls: std::sync::atomic::AtomicUsize,
    }

    impl ScriptedGates {
        fn new(initial: GateSnapshot) -> Arc<Self> {
            Arc::new(Self { current: Mutex::new(initial), snapshot_calls: std::sync::atomic::AtomicUsize::new(0) })
        }

        fn set(&self, next: GateSnapshot) {
            *self.current.lock().expect("gates") = next;
        }
    }

    #[async_trait]
    impl FeatureDenied for ScriptedGates {
        async fn denied(&self, _: Option<&Header>) -> Result<Vec<String>, String> {
            Ok(self.current.lock().expect("gates").combined())
        }

        async fn harness_disabled(&self, _: SessionClass) -> Result<Vec<String>, String> {
            Ok(self.current.lock().expect("gates").harness.clone())
        }

        /// The scripted lists, under the class the session's header makes it (`noFileEdits` is never scripted).
        async fn snapshot(&self, session: Option<&Header>) -> Result<GateSnapshot, String> {
            self.snapshot_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let mut snap = self.current.lock().expect("gates").clone();
            snap.class = crate::run_host::workflow_surface::session_class(session, false);
            Ok(snap)
        }
    }

    struct RecordingPrompt {
        requests: Mutex<Vec<RebuildRequest>>,
        fail_next: std::sync::atomic::AtomicBool,
    }

    impl RecordingPrompt {
        fn new() -> Arc<Self> {
            Arc::new(Self { requests: Mutex::new(Vec::new()), fail_next: std::sync::atomic::AtomicBool::new(false) })
        }
    }

    #[async_trait]
    impl PromptRebuild for RecordingPrompt {
        async fn rebuild(&self, request: RebuildRequest) -> Result<SessionPrompt, String> {
            if self.fail_next.swap(false, std::sync::atomic::Ordering::SeqCst) {
                return Err("injected rebuild failure".into());
            }
            let denied = request.denied.clone();
            let git_context = request.git_context;
            self.requests.lock().expect("requests").push(request);
            let sections = OwnedSections::default();
            Ok(SessionPrompt {
                blocks: SystemBlocks {
                    base: Some(format!("base git={git_context} denied={denied:?}")),
                    stable: Some("stable".into()),
                    core: Some("core".into()),
                    env: Some("env".into()),
                    ..SystemBlocks::default()
                },
                environment_tail: String::new(),
                prompt_identity: json!({}),
                prompt_settings: sections.record(),
                sections,
                response_language: Value::Null,
                profile_revision: String::new(),
                has_project_instructions: false,
            })
        }

        async fn sections(&self, _: &RebuildRequest) -> Result<Option<OwnedSections>, String> {
            Ok(Some(OwnedSections::default()))
        }
    }

    fn host_with_harness(
        store: Arc<dyn ThreadState>,
        prompt: Arc<dyn PromptRebuild>,
        gates: Arc<dyn FeatureDenied>,
        pool: Vec<Arc<dyn Tool>>,
    ) -> Arc<LeadSurfaceHost> {
        let sources = SurfaceSources {
            mode: "lead".into(),
            pool,
            agent_tools: HashSet::new(),
            mcp: Arc::new(NoMcp),
            scopes: Arc::new(Scopes),
            cwd: PathBuf::new(),
            routes: Arc::new(Routes),
            feature_denied: gates,
            connectors: Arc::new(NoConnectors),
            orchestration_mode: Arc::new(String::new),
            hidden_agent: Arc::new(|_| false),
            prompt,
            skills: Arc::new(NoSkills),
            tool_host: Arc::new(NoHost),
            clock: Arc::new(Now),
            sent_prefix: Arc::new(crate::run_host::sent_list::ByLastSend(Arc::new(Now))),
            threads: store,
            messages: Arc::new(NoMessages),
            live: Arc::new(NoneLive),
            workflow: Arc::new(PlainWorkflow),
            config_revision: Arc::new(|| 1),
            surface_generation: SurfaceGeneration::default(),
        };
        Arc::new(LeadSurfaceHost::new(sources).expect("surface host"))
    }

    fn header_tool_names(header: &Header, key: &str) -> Vec<String> {
        header.get(key).and_then(Value::as_array).map(|items| items.iter().map(tool_name).collect()).unwrap_or_default()
    }

    #[tokio::test]
    async fn empty_session_reenabling_eager_builtin_restores_it_and_seeding_uses_one_snapshot() {
        let store = Arc::new(Store(Mutex::new(Header::new())));
        let prompt = RecordingPrompt::new();
        let gates = ScriptedGates::new(GateSnapshot {
            feature_only: vec!["worktree".into()],
            harness: vec!["grep".into(), "git".into(), "find".into(), "worktree".into()],
            ..GateSnapshot::default()
        });
        let pool = vec![stub_tool("read"), stub_tool("grep"), stub_tool("find"), stub_tool("web_fetch"), stub_tool("worktree")];
        let host = host_with_harness(store.clone(), prompt.clone(), gates.clone(), pool);
        let thread = ThreadId::from("t-empty");

        // Agent seed performs one snapshot read and excludes independent denials from `harnessDisabledTools`.
        let agent_header: Header = json!({
            "id": "t-agent",
            "owner": "agent",
            "disallowedTools": ["git"],
            "callerDisallowedTools": ["find"],
        })
        .as_object()
        .cloned()
        .unwrap();
        let seeded_agent = host.seed_agent(&thread, &agent_header).await.unwrap();
        assert_eq!(gates.snapshot_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(seeded_agent["harnessDisabledTools"], json!(["grep"]));
        assert!(!header_tool_names(&seeded_agent, "tools").iter().any(|n| n == "grep"));

        // Lead seed performs one snapshot read; disabling `worktree` in harness alone keeps `git_context == true`.
        gates.set(GateSnapshot { feature_only: Vec::new(), harness: vec!["grep".into(), "worktree".into()], ..GateSnapshot::default() });
        let lead_header: Header = json!({ "toolMode": "lead", "callerDisallowedTools": [] }).as_object().cloned().unwrap();
        let mut seeded_lead = host.seed_imported(&thread, &lead_header).await.unwrap();
        assert_eq!(gates.snapshot_calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(seeded_lead["harnessDisabledTools"], json!(["grep", "worktree"]));
        assert!(!header_tool_names(&seeded_lead, "tools").iter().any(|n| n == "grep"));
        assert!(header_tool_names(&seeded_lead, "tools").iter().any(|n| n == "read"));
        assert!(prompt.requests.lock().unwrap().last().unwrap().git_context, "harness-only worktree disable keeps git_context");

        // Ensure `callerDisallowedTools` is present and reconcile the empty thread after re-enabling `grep` and `worktree`.
        seeded_lead.entry("callerDisallowedTools".to_owned()).or_insert_with(|| json!([]));
        *store.0.lock().unwrap() = seeded_lead;
        gates.set(GateSnapshot::default());
        host.reconcile_empty(&thread).await.unwrap();
        let after = store.0.lock().unwrap().clone();
        assert!(header_tool_names(&after, "tools").iter().any(|n| n == "grep"), "re-enabled eager built-in restored: {:?}", after["tools"]);
        assert!(after.get("harnessDisabledTools").is_none());

        // Turning off the Git feature itself (`feature_only`) sets `git_context == false`.
        gates.set(GateSnapshot { feature_only: vec!["worktree".into()], harness: Vec::new(), ..GateSnapshot::default() });
        host.reconcile_empty(&thread).await.unwrap();
        assert!(!prompt.requests.lock().unwrap().last().unwrap().git_context);

        // `rebuild_request` also keys `git_context` solely on `feature_only`.
        gates.set(GateSnapshot { feature_only: Vec::new(), harness: vec!["worktree".into()], ..GateSnapshot::default() });
        let current = store.0.lock().unwrap().clone();
        let (req, _) = host.rebuild_request(&thread, &current).await.unwrap();
        assert!(req.git_context);
    }

    #[tokio::test]
    async fn seed_agent_hides_setup_memory_goal_and_keeps_recall_while_lead_and_bot_keep_them() {
        let store = Arc::new(Store(Mutex::new(Header::new())));
        let prompt = RecordingPrompt::new();
        let gates = ScriptedGates::new(GateSnapshot { feature_only: Vec::new(), harness: vec!["memory".into(), "setup".into()], ..GateSnapshot::default() });
        let pool = vec![
            stub_tool("read"),
            stub_tool("shell"),
            stub_tool("agent"),
            stub_tool("ask_user"),
            stub_tool("handoff_user"),
            stub_tool("session"),
            stub_tool("setup"),
            stub_tool("memory"),
            stub_tool("goal"),
            stub_tool("recall"),
        ];
        let host = host_with_harness(store, prompt, gates.clone(), pool);

        let agent_header: Header = json!({ "id": "t-agent", "owner": "agent", "callerDisallowedTools": [] }).as_object().cloned().unwrap();
        let seeded_agent = host.seed_agent(&ThreadId::from("t-agent"), &agent_header).await.unwrap();
        let agent_tools = header_tool_names(&seeded_agent, "tools");
        for denied in ["agent", "ask_user", "handoff_user", "session", "setup", "memory", "goal"] {
            assert!(!agent_tools.iter().any(|n| n == denied), "seeded agent kept {denied}: {agent_tools:?}");
        }
        assert!(agent_tools.iter().any(|n| n == "recall"));
        assert!(agent_tools.iter().any(|n| n == "shell"));
        assert!(seeded_agent.get("harnessDisabledTools").is_none(), "class-denied tools must not be adopted by harnessDisabledTools");

        gates.set(GateSnapshot::default());
        let all_visible = |seeded: &Header| -> Vec<String> {
            header_tool_names(seeded, "tools").into_iter().chain(header_tool_names(seeded, "deferredToolCatalog")).collect()
        };
        let lead_header: Header = json!({ "toolMode": "lead", "callerDisallowedTools": [] }).as_object().cloned().unwrap();
        let seeded_lead = all_visible(&host.seed_imported(&ThreadId::from("t-lead"), &lead_header).await.unwrap());
        let bot_header: Header = json!({ "toolMode": "lead", "sessionMode": "agent", "callerDisallowedTools": [] }).as_object().cloned().unwrap();
        let seeded_bot = all_visible(&host.seed_imported(&ThreadId::from("sess_home_mixy"), &bot_header).await.unwrap());
        for visible in [&seeded_lead, &seeded_bot] {
            for kept in ["setup", "memory", "goal", "recall", "shell"] {
                assert!(visible.iter().any(|n| n == kept), "lead/bot lost {kept}: {visible:?}");
            }
        }
    }

    /// `classToolLoading`: a new session is seeded with its class's overrides (a deferred tool made eager, an eager one made
    /// deferred) and keeps them stamped; a later change of the setting leaves a live session's tool list as seeded, even
    /// through a re-apply, while the next new session follows it.
    #[tokio::test]
    async fn tool_loading_overrides_reach_new_sessions_and_never_move_a_live_one() {
        let store = Arc::new(Store(Mutex::new(Header::new())));
        let overrides: BTreeMap<String, ToolLoading> = [("memory".to_owned(), ToolLoading::Eager), ("grep".to_owned(), ToolLoading::Deferred)].into();
        let gates = ScriptedGates::new(GateSnapshot { loading: overrides, ..GateSnapshot::default() });
        let pool = vec![stub_tool("read"), stub_tool("grep"), stub_tool("memory"), stub_tool("office")];
        let host = host_with_harness(store.clone(), RecordingPrompt::new(), gates.clone(), pool);
        let lead_header: Header = json!({ "toolMode": "lead", "callerDisallowedTools": [] }).as_object().cloned().unwrap();
        let thread = ThreadId::from("t-loading");
        let seeded = host.seed_imported(&thread, &lead_header).await.unwrap();
        let eager = header_tool_names(&seeded, "tools");
        assert!(eager.iter().any(|n| n == "memory") && eager.iter().any(|n| n == "read"), "{eager:?}");
        assert!(!eager.iter().any(|n| n == "grep" || n == "office"), "{eager:?}");
        assert!(header_tool_names(&seeded, "deferredToolCatalog").iter().any(|n| n == "grep"));
        assert_eq!(seeded["toolLoadingOverrides"], json!({ "grep": "deferred", "memory": "eager" }));

        // The overrides are cleared and another tool switched off: the live session is re-applied and keeps its loading.
        *store.0.lock().unwrap() = seeded;
        gates.set(GateSnapshot { harness: vec!["office".into()], ..GateSnapshot::default() });
        host.reconcile(&thread, true).await.unwrap();
        let live = store.0.lock().unwrap().clone();
        let eager = header_tool_names(&live, "tools");
        assert!(eager.iter().any(|n| n == "memory") && !eager.iter().any(|n| n == "grep"), "a live session keeps its seeded loading: {eager:?}");
        assert_eq!(live["toolLoadingOverrides"], json!({ "grep": "deferred", "memory": "eager" }));

        // A new session takes the defaults now in force.
        let fresh = host.seed_imported(&ThreadId::from("t-loading-2"), &lead_header).await.unwrap();
        let eager = header_tool_names(&fresh, "tools");
        assert!(eager.iter().any(|n| n == "grep") && !eager.iter().any(|n| n == "memory"), "{eager:?}");
        assert_eq!(fresh["toolLoadingOverrides"], json!({}), "a seed without overrides is stamped too");

        // A sub-agent's seed stamps its class's overrides too, and its empty thread's surface follows them.
        let agent_loading: BTreeMap<String, ToolLoading> = [("read".to_owned(), ToolLoading::Deferred)].into();
        gates.set(GateSnapshot { loading: agent_loading, ..GateSnapshot::default() });
        let agent_header: Header = json!({ "id": "t-agent", "owner": "agent", "callerDisallowedTools": [] }).as_object().cloned().unwrap();
        let seeded_agent = host.seed_agent(&ThreadId::from("t-agent"), &agent_header).await.unwrap();
        assert_eq!(seeded_agent["toolLoadingOverrides"], json!({ "read": "deferred" }));
        let (change, _) = host.empty_surface_change(&ThreadId::from("t-agent"), &seeded_agent, None).await.unwrap();
        let settled = with_change(seeded_agent, change);
        let eager = header_tool_names(&settled, "tools");
        assert!(!eager.iter().any(|n| n == "read") && eager.iter().any(|n| n == "grep"), "{eager:?}");
    }

    /// A fork's prompt and tools are composed before anything of it is stored. The reasoning of the rows it continues was made
    /// on its source's prefix: it is rebound at the first turn only when that prefix moved.
    #[tokio::test]
    async fn a_fork_composed_before_it_is_stored_owes_a_rebind_only_when_its_prefix_moved() {
        let store = Arc::new(Store(Mutex::new(Header::new())));
        let gates = ScriptedGates::new(GateSnapshot::default());
        let pool = vec![stub_tool("read"), stub_tool("grep"), stub_tool("memory")];
        let host = host_with_harness(store.clone(), RecordingPrompt::new(), gates.clone(), pool);
        let lead_header: Header = json!({ "toolMode": "lead", "callerDisallowedTools": [] }).as_object().cloned().unwrap();
        let source = host.seed_imported(&ThreadId::from("t-source"), &lead_header).await.unwrap();
        let fork = ThreadId::from("t-fork");
        let same = host.compose_unstored(&fork, source.clone()).await.unwrap();
        assert_eq!(prefix(&same), prefix(&source));
        assert!(same.get("thinkingRebindPending").is_none());
        gates.set(GateSnapshot { loading: [("memory".to_owned(), ToolLoading::Eager)].into(), ..GateSnapshot::default() });
        let moved = host.compose_unstored(&fork, source).await.unwrap();
        assert!(header_tool_names(&moved, "tools").iter().any(|n| n == "memory"), "{:?}", moved["tools"]);
        assert_eq!(moved["thinkingRebindPending"], json!(true));
        assert!(store.0.lock().unwrap().is_empty(), "nothing of it is written");
    }

    #[tokio::test]
    async fn an_unsent_harness_toggle_updates_tools_and_prompt_while_unchanged_skips_rebuild() {
        let schema = json!({ "type": "object", "properties": {} });
        let doc = |name: &str| json!({ "name": name, "description": format!("{name}."), "inputSchema": schema });
        let initial = compacted(json!({
            "lastProviderSendAt": 0,
            "toolMode": "lead",
            "callerDisallowedTools": [],
            "disallowedTools": [],
            "tools": [doc("read"), doc("grep")],
            "deferredToolCatalog": [doc("read"), doc("grep"), doc("web_fetch"), doc("local_fetch")],
        }));
        let store = Arc::new(Store(Mutex::new(initial)));
        let prompt = RecordingPrompt::new();
        let gates = ScriptedGates::new(GateSnapshot::default());
        let pool = vec![stub_tool("read"), stub_tool("grep"), stub_tool("web_fetch")];
        let host = host_with_harness(store.clone(), prompt.clone(), gates.clone(), pool);
        let thread = ThreadId::from("t-warm");

        // Unchanged warm turn does not rebuild the prompt or alter the prefix.
        let before = store.0.lock().unwrap().clone();
        host.reconcile(&thread, true).await.unwrap();
        assert_eq!(prompt.requests.lock().unwrap().len(), 0);
        assert_eq!(prefix(&store.0.lock().unwrap()), prefix(&before));

        // Disabling `grep` (eager) and `web_fetch` drops schemas/aliases and rebuilds the warm prompt once.
        gates.set(GateSnapshot { feature_only: Vec::new(), harness: vec!["grep".into(), "web_fetch".into()], ..GateSnapshot::default() });
        host.reconcile(&thread, true).await.unwrap();
        assert_eq!(prompt.requests.lock().unwrap().len(), 1);
        let disabled = store.0.lock().unwrap().clone();
        assert!(!header_tool_names(&disabled, "tools").iter().any(|n| n == "grep"));
        assert!(header_tool_names(&disabled, "tools").iter().any(|n| n == "read"));
        let catalog = header_tool_names(&disabled, "deferredToolCatalog");
        assert!(!catalog.iter().any(|n| matches!(n.as_str(), "grep" | "web_fetch" | "local_fetch")));
        assert_eq!(disabled["harnessDisabledTools"], json!(["grep", "web_fetch"]));
        let base = disabled["promptBase"].as_str().unwrap_or_default();
        assert!(base.contains("grep") && base.contains("web_fetch"), "{base}");

        // Repeat warm turn with the same harness set does not rebuild again.
        host.reconcile(&thread, true).await.unwrap();
        assert_eq!(prompt.requests.lock().unwrap().len(), 1);
        assert_eq!(prefix(&store.0.lock().unwrap()), prefix(&disabled));

        // Re-enabling `grep` and `web_fetch` restores `grep` into `tools` and rebuilds the prompt.
        gates.set(GateSnapshot::default());
        host.reconcile(&thread, true).await.unwrap();
        assert_eq!(prompt.requests.lock().unwrap().len(), 2);
        let restored = store.0.lock().unwrap().clone();
        assert!(header_tool_names(&restored, "tools").iter().any(|n| n == "grep"), "{:?}", restored["tools"]);
        assert!(restored.get("harnessDisabledTools").is_none());
    }

    #[tokio::test]
    async fn an_unsent_harness_fold_preserves_independent_denials_and_retries_after_failure() {
        let schema = json!({ "type": "object", "properties": {} });
        let doc = |name: &str| json!({ "name": name, "description": format!("{name}."), "inputSchema": schema });
        let initial = compacted(json!({
            "lastProviderSendAt": 0,
            "toolMode": "lead",
            "callerDisallowedTools": [],
            "disallowedTools": ["git"],
            "tools": [doc("read"), doc("grep")],
            "deferredToolCatalog": [doc("read"), doc("grep")],
        }));
        let store = Arc::new(Store(Mutex::new(initial)));
        let prompt = RecordingPrompt::new();
        let gates = ScriptedGates::new(GateSnapshot::default());
        let pool = vec![stub_tool("read"), stub_tool("grep"), stub_tool("git")];
        let host = host_with_harness(store.clone(), prompt.clone(), gates.clone(), pool);
        let thread = ThreadId::from("t-warm-edge");

        // Record the initial baseline in `applied_to`, then fail a staged disable and revert back to baseline.
        host.reconcile(&thread, true).await.unwrap();
        gates.set(GateSnapshot { feature_only: Vec::new(), harness: vec!["git".into(), "grep".into()], ..GateSnapshot::default() });
        prompt.fail_next.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(host.reconcile(&thread, true).await.is_err());
        let after_fail = store.0.lock().unwrap().clone();
        assert_eq!(after_fail["harnessDisabledTools"], json!(["grep"]));
        assert_eq!(after_fail["harnessFoldPending"], json!(true));
        assert!(header_tool_names(&after_fail, "tools").iter().any(|n| n == "grep"), "eager tool stays until fold succeeds");

        // Reverting back to the previously applied baseline must still re-run staging and clear stale provenance.
        gates.set(GateSnapshot::default());
        host.reconcile(&thread, true).await.unwrap();
        let after_revert = store.0.lock().unwrap().clone();
        assert!(after_revert.get("harnessDisabledTools").is_none());
        assert!(after_revert.get("harnessFoldPending").is_none());
        assert!(header_tool_names(&after_revert, "tools").iter().any(|n| n == "grep"));
        let revert_denied = strings(after_revert.get("disallowedTools"));
        assert!(revert_denied.iter().any(|n| n == "git"), "{revert_denied:?}");
        assert!(!revert_denied.iter().any(|n| n == "grep"), "{revert_denied:?}");

        // Fail a staged disable again, then retry with the same harness set unchanged.
        gates.set(GateSnapshot { feature_only: Vec::new(), harness: vec!["git".into(), "grep".into()], ..GateSnapshot::default() });
        prompt.fail_next.store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(host.reconcile(&thread, true).await.is_err());
        assert_eq!(store.0.lock().unwrap()["harnessFoldPending"], json!(true));

        host.reconcile(&thread, true).await.unwrap();
        let after_retry = store.0.lock().unwrap().clone();
        assert!(after_retry.get("harnessFoldPending").is_none());
        assert!(!header_tool_names(&after_retry, "tools").iter().any(|n| n == "grep"));
        assert!(strings(after_retry.get("disallowedTools")).iter().any(|n| n == "git"));
        assert_eq!(after_retry["harnessDisabledTools"], json!(["grep"]));

        // Repeat turn does not rebuild again.
        let count_after_retry = prompt.requests.lock().unwrap().len();
        host.reconcile(&thread, true).await.unwrap();
        assert_eq!(prompt.requests.lock().unwrap().len(), count_after_retry);

        // Re-enabling both `git` and `grep` restores `grep` while keeping independent `git` denied across the warm fold.
        gates.set(GateSnapshot::default());
        host.reconcile(&thread, true).await.unwrap();
        let after_reopen = store.0.lock().unwrap().clone();
        assert!(after_reopen.get("harnessDisabledTools").is_none());
        assert!(after_reopen.get("harnessFoldPending").is_none());
        assert!(header_tool_names(&after_reopen, "tools").iter().any(|n| n == "grep"));
        assert!(!header_tool_names(&after_reopen, "tools").iter().any(|n| n == "git"));
        let after_denied = strings(after_reopen.get("disallowedTools"));
        assert!(after_denied.iter().any(|n| n == "git"), "{after_denied:?}");
        assert!(!after_denied.iter().any(|n| n == "grep"), "{after_denied:?}");
        let last_denied = prompt.requests.lock().unwrap().last().unwrap().denied.clone();
        assert!(last_denied.iter().any(|n| n == "git"), "{last_denied:?}");
        assert!(!last_denied.iter().any(|n| n == "grep"), "{last_denied:?}");
    }

    #[tokio::test]
    async fn harness_toggle_keeps_an_agents_stored_full_surface_mode() {
        let schema = json!({ "type": "object", "properties": {} });
        let doc = |name: &str| json!({ "name": name, "description": format!("{name}."), "inputSchema": schema });
        for identity in [true, false] {
            let mut initial = compacted(json!({
                "lastProviderSendAt": 0,
                "owner": "agent",
                "provider": "openai-oauth",
                "model": "m",
                "deferredSurfaceMode": "full",
                "callerDisallowedTools": [],
                "disallowedTools": [],
                "tools": [doc("read"), doc("grep")],
                "deferredToolCatalog": [doc("read"), doc("grep"), doc("shell")],
            }));
            if !identity {
                initial.shift_remove("promptIdentity");
            }
            let store = Arc::new(Store(Mutex::new(initial)));
            let gates = ScriptedGates::new(GateSnapshot::default());
            let pool = vec![stub_tool("read"), stub_tool("grep"), stub_tool("shell")];
            let host = host_with_harness(store.clone(), RecordingPrompt::new(), gates.clone(), pool);
            let thread = ThreadId::from("t-agent-harness");
            host.reconcile(&thread, true).await.unwrap();

            gates.set(GateSnapshot { feature_only: Vec::new(), harness: vec!["grep".into()], ..GateSnapshot::default() });
            host.reconcile(&thread, true).await.unwrap();
            let disabled = store.0.lock().unwrap().clone();
            assert_eq!(disabled["deferredSurfaceMode"], "full", "identity={identity}");
            assert!(!header_tool_names(&disabled, "tools").iter().any(|n| n == "grep" || n == "shell"), "identity={identity}: {:?}", disabled["tools"]);

            gates.set(GateSnapshot::default());
            host.reconcile(&thread, true).await.unwrap();
            let restored = store.0.lock().unwrap().clone();
            assert_eq!(restored["deferredSurfaceMode"], "full", "identity={identity}");
            let tools = header_tool_names(&restored, "tools");
            assert!(tools.iter().any(|n| n == "grep") && !tools.iter().any(|n| n == "shell"), "identity={identity}: {tools:?}");
            // A thread seeded before the loading stamp keeps the `full` mode's eager set through every re-apply.
            let defaults = names(&restored, "deferredDefaultTools");
            assert!(!defaults.iter().any(|n| n == "shell"), "identity={identity}: {defaults:?}");
        }
    }

    /// Without a compaction's mark the same conversation keeps its prompt at a warm turn start, whatever moved.
    #[tokio::test]
    async fn a_warm_turn_start_with_no_fold_owed_keeps_its_prompt() {
        let store = Arc::new(Store(Mutex::new(compacted(json!({})))));
        let host = host_with(store.clone(), Arc::new(Composed("new core")), Arc::new(PlainWorkflow));
        host.reconcile(&ThreadId::from("t"), true).await.expect("a warm turn start");
        assert_eq!(store.0.lock().expect("store")["bp3CoreContext"], "old core");
    }
}

mod mcp_startup {
    use std::sync::OnceLock;
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering;
    use std::time::Duration;

    use mixdog_core_api::CallContext;
    use mixdog_core_api::CoreRequest;
    use mixdog_core_api::DomainService;
    use mixdog_core_api::Reply;
    use mixdog_core_api::ThreadDirectory;
    use mixdog_core_api::domain::provider::ToolDefinition;
    use mixdog_core_api::domain::tool::ToolAnnotations;
    use mixdog_core_api::domain::tool::ToolContext;
    use mixdog_core_api::domain::tool::ToolOutcome;
    use mixdog_core_api::domain::tool::ToolOutput;
    use mixdog_core_api::domain::tool::ToolSpec;
    use mixdog_core_api::ids::ConnectionId;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_ports::ports::route::Route;
    use mixdog_core_ports::ports::threads::Section;
    use mixdog_core_session::session::SessionDirectory;
    use mixdog_core_session::session::agent_registry::Row;
    use mixdog_core_session::session::testing::Rig;
    use mixdog_core_session::session::thread_state::SessionThreads;
    use mixdog_core_session::session::thread_switches::SurfaceFailure;
    use mixdog_mcp::McpHub;
    use mixdog_mcp::McpIo;
    use mixdog_mcp::McpServerConfig;
    use mixdog_mcp::hub::ScopeReleased;
    use mixdog_mcp::result::OutputPolicy;
    use mixdog_mcp::scope_runtime::Resolved;
    use mixdog_mcp::scope_runtime::ScopeConfigs;
    use mixdog_mcp::scope_runtime::ScopeRuntime;
    use mixdog_mcp::scopes::ExtensionScopes;
    use mixdog_mcp::server::ServerState;
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;
    use tokio::sync::Notify;

    use super::*;
    use crate::run_host::context_world::snapshot_tools;
    use crate::run_host::session_tools::HubMcp;

    struct Gate {
        open: AtomicBool,
        notify: Notify,
    }

    impl Gate {
        fn new() -> Arc<Self> {
            Arc::new(Self { open: AtomicBool::new(false), notify: Notify::new() })
        }

        fn open(&self) {
            self.open.store(true, Ordering::SeqCst);
            self.notify.notify_waiters();
        }

        async fn wait(&self) {
            loop {
                let notified = self.notify.notified();
                if self.open.load(Ordering::SeqCst) {
                    return;
                }
                notified.await;
            }
        }
    }

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> Option<(String, Vec<u8>)> {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let header_end = loop {
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
        };
        let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
        let mut lines = head.lines();
        let method = lines.next()?.split(' ').next()?.to_owned();
        let length: usize = lines
            .filter_map(|line| line.split_once(':'))
            .find(|(k, _)| k.trim().eq_ignore_ascii_case("content-length"))
            .and_then(|(_, v)| v.trim().parse().ok())
            .unwrap_or(0);
        while buf.len() < header_end + length {
            let n = stream.read(&mut chunk).await.ok()?;
            if n == 0 {
                return None;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        Some((method, buf[header_end..header_end + length].to_vec()))
    }

    async fn write_http_response(stream: &mut tokio::net::TcpStream, status: &str, headers: &[(&str, &str)], body: &str) {
        let mut out = format!("HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n", body.len());
        for (k, v) in headers {
            out.push_str(&format!("{k}: {v}\r\n"));
        }
        out.push_str("\r\n");
        out.push_str(body);
        let _ = stream.write_all(out.as_bytes()).await;
    }

    /// Loopback HTTP server that accepts connections and never replies, keeping sockets open until aborted.
    async fn spawn_stuck_server() -> (String, Arc<Gate>, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind stuck listener");
        let url = format!("http://{}/mcp", listener.local_addr().expect("addr"));
        let accepted = Gate::new();
        let accepted_task = accepted.clone();
        let task = tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((stream, _)) = listener.accept().await {
                held.push(stream);
                accepted_task.open();
            }
        });
        (url, accepted, task)
    }

    /// Loopback Streamable HTTP MCP server advertising `tools`; when `gate` is present, `initialize`
    /// waits until the gate opens.
    async fn spawn_mcp_http_server(tools: Vec<(&'static str, &'static str)>, gate: Option<Arc<Gate>>) -> (String, Arc<Gate>, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind mcp listener");
        let url = format!("http://{}/mcp", listener.local_addr().expect("addr"));
        let arrived = Gate::new();
        let arrived_task = arrived.clone();
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let tools = tools.clone();
                let gate = gate.clone();
                let arrived_task = arrived_task.clone();
                tokio::spawn(async move {
                    let Some((method, body)) = read_http_request(&mut stream).await else { return };
                    if method != "POST" {
                        write_http_response(&mut stream, "405 Method Not Allowed", &[], "").await;
                        return;
                    }
                    let Ok(message) = serde_json::from_slice::<Value>(&body) else { return };
                    let rpc = message["method"].as_str().unwrap_or_default();
                    let id = message["id"].clone();
                    match rpc {
                        "initialize" => {
                            arrived_task.open();
                            if let Some(gate) = gate {
                                gate.wait().await;
                            }
                            let result = json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": { "protocolVersion": "2025-06-18", "capabilities": { "tools": {} } }
                            });
                            write_http_response(
                                &mut stream,
                                "200 OK",
                                &[("content-type", "application/json"), ("mcp-session-id", "sess-1")],
                                &result.to_string(),
                            )
                            .await;
                        }
                        "tools/list" => {
                            let listed: Vec<Value> =
                                tools.iter().map(|(name, desc)| json!({ "name": name, "description": desc, "inputSchema": { "type": "object" } })).collect();
                            let result = json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": listed } });
                            write_http_response(&mut stream, "200 OK", &[("content-type", "application/json")], &result.to_string()).await;
                        }
                        _ => write_http_response(&mut stream, "202 Accepted", &[], "").await,
                    }
                });
            }
        });
        (url, arrived, task)
    }

    struct FixedConfigs(Vec<McpServerConfig>);
    #[async_trait]
    impl ScopeConfigs for FixedConfigs {
        async fn resolve(&self, _: &str, _: &str, _: Option<&str>) -> Resolved {
            Resolved { configs: self.0.clone(), targets: Vec::new(), data_folders: Vec::new() }
        }
    }

    struct RuntimeScopes {
        runtime: Arc<ScopeRuntime>,
        on_await_within: Option<Arc<Notify>>,
    }

    #[async_trait]
    impl McpScopes for RuntimeScopes {
        async fn open(&self, scope: &str, owner: &str, cwd: &std::path::Path) -> Result<(), ScopeReleased> {
            self.runtime.open(scope, owner, &cwd.to_string_lossy()).await
        }
        fn start(&self, scope: &str, owner: &str, cwd: &std::path::Path) -> Result<(), ScopeReleased> {
            self.runtime.start(scope, owner, &cwd.to_string_lossy())
        }
        fn first_connect_settled(&self, scope: &str) -> bool {
            self.runtime.first_connect_settled(scope)
        }
        fn release(&self, owner: &str) {
            self.runtime.release(owner);
        }
        fn release_scope(&self, scope: &str) {
            self.runtime.release_scope(scope);
        }
        fn start_runtime(&self, cwd: &std::path::Path) -> Result<String, ScopeReleased> {
            self.runtime.start_runtime(&cwd.to_string_lossy())
        }
        async fn await_initial(&self, scope: &str) {
            self.runtime.await_initial(scope).await;
        }
        async fn await_initial_within(&self, scope: &str, cap: Duration) {
            if let Some(notify) = &self.on_await_within {
                notify.notify_waiters();
            }
            self.runtime.await_initial_within(scope, cap).await;
        }
    }

    #[derive(Default)]
    struct LateThreads(OnceLock<Arc<dyn ThreadState>>);

    impl LateThreads {
        fn inner(&self) -> &Arc<dyn ThreadState> {
            self.0.get().expect("threads bound")
        }
    }

    #[async_trait]
    impl ThreadState for LateThreads {
        async fn header(&self, thread: &ThreadId) -> Result<Header, PortError> {
            self.inner().header(thread).await
        }
        async fn patch_header(&self, thread: &ThreadId, set: Map<String, Value>, unset: Vec<String>) -> Result<(), PortError> {
            self.inner().patch_header(thread, set, unset).await
        }
        async fn patch_header_at(
            &self,
            thread: &ThreadId,
            at: &mixdog_core_ports::ports::threads::RunFence,
            expect: Map<String, Value>,
            set: Map<String, Value>,
            unset: Vec<String>,
        ) -> Result<mixdog_core_ports::ports::threads::FencedPatch, PortError> {
            self.inner().patch_header_at(thread, at, expect, set, unset).await
        }
        async fn patch_header_if(
            &self,
            thread: &ThreadId,
            expect: Map<String, Value>,
            set: Map<String, Value>,
            unset: Vec<String>,
        ) -> Result<Option<Map<String, Value>>, PortError> {
            self.inner().patch_header_if(thread, expect, set, unset).await
        }
        async fn store_header(
            &self,
            thread: &ThreadId,
            write: mixdog_core_ports::ports::threads::HeaderWrite,
        ) -> mixdog_core_ports::ports::threads::HeaderStored {
            self.inner().store_header(thread, write).await
        }
        fn log_identity(&self, thread: &ThreadId) -> Option<String> {
            self.inner().log_identity(thread)
        }
        async fn held_fields(&self, thread: &ThreadId, keys: &'static [&'static str]) -> Result<Map<String, Value>, mixdog_tools::orch::util::PortError> {
            self.inner().held_fields(thread, keys).await
        }
        async fn publish(&self, thread: &ThreadId, section: Section) -> Result<(), PortError> {
            self.inner().publish(thread, section).await
        }
    }

    struct DummyTool(ToolSpec);
    #[async_trait]
    impl Tool for DummyTool {
        fn spec(&self) -> &ToolSpec {
            &self.0
        }
        async fn call(&self, _: &ToolContext, _: Value) -> ToolOutcome {
            Ok(ToolOutput::default())
        }
    }

    fn builtin_tool(name: &str) -> Arc<dyn Tool> {
        Arc::new(DummyTool(ToolSpec {
            name: name.to_owned(),
            title: None,
            trigger: None,
            public: true,
            aliases: Vec::new(),
            description: format!("{name} tool"),
            input_schema: json!({ "type": "object" }),
            annotations: ToolAnnotations::default(),
            parallel_safe: true,
            exclusive_with: Vec::new(),
        }))
    }

    struct Now;
    impl Clock for Now {
        fn now_ms(&self) -> i64 {
            1_000
        }
    }

    struct NoSkills;
    #[async_trait]
    impl SkillsListed for NoSkills {
        async fn any_for(&self, _: &std::path::Path) -> Result<bool, String> {
            Ok(false)
        }
    }

    struct AnthropicRoutes;
    impl LiveRoute for AnthropicRoutes {
        fn route(&self, _: &ThreadId) -> Route {
            json!({ "provider": "anthropic-oauth", "model": "claude-opus-4-6" }).as_object().expect("route").clone()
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

    struct PlainPrompt;
    #[async_trait]
    impl PromptRebuild for PlainPrompt {
        async fn rebuild(&self, _: RebuildRequest) -> Result<SessionPrompt, String> {
            let sections = OwnedSections::default();
            Ok(SessionPrompt {
                blocks: SystemBlocks {
                    base: Some("base".into()),
                    stable: Some("stable".into()),
                    core: Some("core".into()),
                    env: Some("env".into()),
                    ..SystemBlocks::default()
                },
                environment_tail: String::new(),
                prompt_identity: json!({}),
                prompt_settings: sections.record(),
                sections,
                response_language: Value::Null,
                profile_revision: String::new(),
                has_project_instructions: false,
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

    struct PlainSurfaceHost;
    impl ToolSurfaceHost for PlainSurfaceHost {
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
        fn while_idle(&self, _: &str, at: &mut dyn FnMut() -> bool) -> bool {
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

    struct Harness {
        _artifacts: tempfile::TempDir,
        hub: Arc<McpHub>,
        runtime: Arc<ScopeRuntime>,
        host: Arc<LeadSurfaceHost>,
        directory: Arc<SessionDirectory>,
    }

    fn harness(configs: Vec<McpServerConfig>) -> Harness {
        harness_with_grace_hook(configs, None)
    }

    fn harness_with_grace_hook(configs: Vec<McpServerConfig>, on_await_within: Option<Arc<Notify>>) -> Harness {
        let artifacts = tempfile::tempdir().expect("tempdir");
        let tokens = mixdog_rt::testing::tokens();
        let io = McpIo { spawn: tokens.spawn_io, durability: tokens.durability_io, cpu: tokens.cpu_bulk };
        let hub = McpHub::new(io, artifacts.path().to_path_buf(), OutputPolicy::default());
        let runtime = ScopeRuntime::new(hub.clone(), Arc::new(FixedConfigs(configs)));
        let scopes: Arc<dyn McpScopes> = Arc::new(RuntimeScopes { runtime: runtime.clone(), on_await_within });
        let mcp = Arc::new(HubMcp { hub: hub.clone(), scopes: Arc::new(ExtensionScopes::default), connects: scopes.clone() });
        let late_threads = Arc::new(LateThreads::default());
        let sources = SurfaceSources {
            mode: "lead".to_owned(),
            pool: vec![builtin_tool("read")],
            agent_tools: HashSet::new(),
            mcp,
            scopes,
            cwd: artifacts.path().to_path_buf(),
            routes: Arc::new(AnthropicRoutes),
            feature_denied: Arc::new(NoGates),
            connectors: Arc::new(NoConnectors),
            orchestration_mode: Arc::new(String::new),
            hidden_agent: Arc::new(|_| false),
            prompt: Arc::new(PlainPrompt),
            skills: Arc::new(NoSkills),
            tool_host: Arc::new(PlainSurfaceHost),
            clock: Arc::new(Now),
            sent_prefix: Arc::new(crate::run_host::sent_list::ByLastSend(Arc::new(Now))),
            threads: late_threads.clone(),
            messages: Arc::new(NoMessages),
            live: Arc::new(NoneLive),
            workflow: Arc::new(PlainWorkflow),
            config_revision: Arc::new(|| 1),
            surface_generation: SurfaceGeneration::default(),
        };
        let host = Arc::new(LeadSurfaceHost::new(sources).expect("host"));
        let rig = Rig::new();
        let mut deps = rig.deps_parts(rig.store.clone());
        deps.new_tools = host.clone();
        let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
        assert!(late_threads.0.set(Arc::new(SessionThreads::new(directory.clone()))).is_ok());
        Harness { _artifacts: artifacts, hub, runtime, host, directory }
    }

    fn http_server_config(name: &str, url: &str) -> McpServerConfig {
        // Real default 30s startup budget: no shortened timeout.
        McpServerConfig::from_entry(name, &json!({ "type": "http", "url": url }), &Default::default()).expect("http server config")
    }

    async fn start_thread(directory: &SessionDirectory, op: &str, params: Value) -> ThreadId {
        let req = CoreRequest {
            method: Method("thread/start"),
            params,
            op: Some(OpId::from(op)),
            ctx: CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, tokio_util::sync::CancellationToken::new()),
        };
        let reply = directory.request(req).await.expect("thread/start");
        let Reply::Subscribe(subscribe) = reply else { panic!("expected Reply::Subscribe") };
        ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"))
    }

    async fn wait_server_ready(hub: &McpHub, scope: &str, name: &str) {
        tokio::time::timeout(Duration::from_secs(5), async {
            let server = loop {
                if let Some(server) = hub.server_in(scope, name) {
                    break server;
                }
                tokio::task::yield_now().await;
            };
            let mut rx = server.subscribe();
            let _ = rx.wait_for(|state| matches!(**state, ServerState::Ready(_))).await;
        })
        .await
        .expect("server did not reach Ready");
    }

    fn catalog_names(header: &Header, key: &str) -> Vec<String> {
        header.get(key).and_then(Value::as_array).into_iter().flatten().filter_map(|tool| tool.get("name").and_then(Value::as_str).map(str::to_owned)).collect()
    }

    fn system_text(header: &Header) -> String {
        SystemBlocks::from_header(header)
            .node_messages()
            .into_iter()
            .filter_map(|msg| msg.get("content").and_then(Value::as_str).map(str::to_owned))
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// Defect caught: `thread/start` (`kind: "control"` or normal) or pre-session preview awaiting
    /// MCP startup when a configured server never answers. The server's startup budget is a day, so its
    /// connect does not settle while the test runs: a start that waits for it never returns.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn never_answering_server_does_not_delay_thread_start() {
        let (url, accepted, server_task) = spawn_stuck_server().await;
        let grace = Arc::new(Notify::new());
        let mut stuck = http_server_config("stuck", &url);
        stuck.startup_timeout = Some(Duration::from_secs(86_400));
        let h = harness_with_grace_hook(vec![stuck], Some(grace.clone()));
        let mut graced = std::pin::pin!(grace.notified());
        graced.as_mut().enable();

        // Mirror daemon boot: start the runtime scope in the background and confirm the stuck server
        // has received the connect attempt and is hanging.
        let runtime_scope = h.runtime.start_runtime(&h._artifacts.path().to_string_lossy()).expect("start runtime");
        accepted.wait().await;
        assert!(!h.runtime.first_connect_settled(&runtime_scope), "stuck server must still be connecting");

        let control = start_thread(&h.directory, "op-control", json!({ "opId": "op-control", "kind": "control" })).await;
        let normal = start_thread(&h.directory, "op-project", json!({ "opId": "op-project", "kind": "project", "projectPath": h._artifacts.path() })).await;
        let preview = h.host.preview_surface().await.expect("preview surface");
        assert!(futures::poll!(graced.as_mut()).is_pending(), "no start waits a grace for a connecting MCP server");
        assert_eq!(preview.get("mcpScopeId").and_then(Value::as_str), Some(runtime_scope.as_str()));

        let control_header = h.directory.stored_header(&control).await.expect("control header");
        assert_eq!(control_header.get("mcpScopeId").and_then(Value::as_str), Some(runtime_scope.as_str()));
        assert_eq!(control_header.get("deferredInitialRefreshPending"), Some(&json!(true)));
        assert!(!catalog_names(&control_header, "deferredToolCatalog").iter().any(|n| n.starts_with("mcp__stuck__")));
        assert!(!system_text(&control_header).contains("mcp__stuck"));

        // The first turn of a thread that is not an agent's has no wait either: it never asks for an agent's grace, and a wait for
        // the connect itself never ends.
        h.host.reconcile(&control, true).await.expect("reconcile");
        assert!(futures::poll!(graced.as_mut()).is_pending(), "turn 1 reconcile must not wait for a connecting MCP server");
        let after_turn1 = h.directory.stored_header(&control).await.expect("control header after turn 1");
        assert_eq!(after_turn1.get("deferredInitialRefreshPending"), Some(&json!(false)));
        assert!(!catalog_names(&after_turn1, "deferredToolCatalog").iter().any(|n| n.starts_with("mcp__stuck__")));
        assert!(!system_text(&after_turn1).contains("mcp__stuck"));
        assert!(!h.runtime.first_connect_settled(&runtime_scope), "stuck server is still connecting");
        assert!(h.directory.stored_header(&normal).await.expect("normal header").get("mcpScopeId").is_some());

        h.hub.close_all().await;
        server_task.abort();
    }

    /// Defect caught: a late-connecting MCP server failing to appear at the next request boundary,
    /// mutating the warm boot manifest, or reordering already-exposed tools on later connects.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn late_connecting_server_exposes_tools_on_next_request_with_stable_ordering() {
        let zeta_gate = Gate::new();
        let alpha_gate = Gate::new();
        let (zeta_url, zeta_arrived, zeta_task) = spawn_mcp_http_server(vec![("ping", "Ping zeta.")], Some(zeta_gate.clone())).await;
        let (alpha_url, alpha_arrived, alpha_task) = spawn_mcp_http_server(vec![("pong", "Pong alpha.")], Some(alpha_gate.clone())).await;
        let h = harness(vec![http_server_config("zeta", &zeta_url), http_server_config("alpha", &alpha_url)]);

        let thread = start_thread(&h.directory, "op-late", json!({ "opId": "op-late", "kind": "control" })).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            zeta_arrived.wait().await;
            alpha_arrived.wait().await;
        })
        .await
        .expect("both late servers reached initialize");

        // Turn 1 starts and enters its first request boundary while both servers are still connecting.
        h.host.reconcile(&thread, true).await.expect("turn 1 reconcile");
        h.host.refresh_mcp(&thread).await.expect("turn 1 boundary refresh");
        let h1 = h.directory.stored_header(&thread).await.expect("h1");
        let scope = h1["mcpScopeId"].as_str().expect("scope").to_owned();
        let prompt_before = SystemBlocks::from_header(&h1).node_messages();
        let boot_catalog_before = catalog_names(&h1, "deferredToolCatalog");
        assert!(!boot_catalog_before.iter().any(|n| n.starts_with("mcp__")));
        assert!(catalog_names(&h1, "deferredLateToolCatalog").is_empty());

        // "zeta" finishes connecting first; the very next request boundary surfaces its tool while keeping the boot prefix frozen.
        zeta_gate.open();
        wait_server_ready(&h.hub, &scope, "zeta").await;
        h.host.refresh_mcp(&thread).await.expect("refresh after zeta connects");
        let h2 = h.directory.stored_header(&thread).await.expect("h2");
        assert_eq!(SystemBlocks::from_header(&h2).node_messages(), prompt_before, "boot system prompt stays warm");
        assert_eq!(catalog_names(&h2, "deferredToolCatalog"), boot_catalog_before, "boot catalog stays frozen");
        assert_eq!(catalog_names(&h2, "deferredLateToolCatalog"), vec!["mcp__zeta__ping"]);
        assert_eq!(h2["deferredMcpToolNames"], json!(["mcp__zeta__ping"]));
        assert!(h2["pendingDeferredToolDelta"]["added"].to_string().contains("mcp__zeta__ping"));

        let eager = vec![ToolDefinition {
            name: "read".to_owned(),
            description: "read tool".to_owned(),
            input_schema: json!({ "type": "object" }),
            defer_loading: false,
            freeform: None,
        }];
        let wire_after_zeta: Vec<String> =
            snapshot_tools(&h2, eager.clone(), vec!["mcp__zeta__ping".to_owned()], "anthropic-oauth").into_iter().map(|t| t.name).collect();
        assert_eq!(wire_after_zeta, vec!["read", "mcp__zeta__ping"]);

        // "alpha" (lexicographically earlier than "zeta") connects even later: it appends after
        // "zeta" so the existing prompt-cache wire order never shifts.
        alpha_gate.open();
        wait_server_ready(&h.hub, &scope, "alpha").await;
        h.host.refresh_mcp(&thread).await.expect("refresh after alpha connects");
        let h3 = h.directory.stored_header(&thread).await.expect("h3");
        assert_eq!(SystemBlocks::from_header(&h3).node_messages(), prompt_before, "boot system prompt remains frozen");
        assert_eq!(catalog_names(&h3, "deferredLateToolCatalog"), vec!["mcp__zeta__ping", "mcp__alpha__pong"]);
        assert!(h3["pendingDeferredToolDelta"]["added"].to_string().contains("mcp__alpha__pong"));

        let wire_after_alpha: Vec<String> =
            snapshot_tools(&h3, eager.clone(), vec!["mcp__zeta__ping".to_owned(), "mcp__alpha__pong".to_owned()], "anthropic-oauth")
                .into_iter()
                .map(|t| t.name)
                .collect();
        assert_eq!(wire_after_alpha, vec!["read", "mcp__zeta__ping", "mcp__alpha__pong"]);

        // A further refresh with no changes keeps the exact same tool order.
        h.host.refresh_mcp(&thread).await.expect("steady refresh");
        let h4 = h.directory.stored_header(&thread).await.expect("h4");
        assert_eq!(catalog_names(&h4, "deferredLateToolCatalog"), vec!["mcp__zeta__ping", "mcp__alpha__pong"]);

        h.hub.close_all().await;
        zeta_task.abort();
        alpha_task.abort();
    }
}
