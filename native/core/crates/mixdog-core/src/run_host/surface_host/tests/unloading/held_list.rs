//! The bytes a running conversation's requests lead with, across everything that moves the tool list under it.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};

use mixdog_core_api::domain::tool::{StoredTool, ToolAnnotations, ToolContext, ToolOutcome, ToolSpec};
use mixdog_core_session::session::ResumedTools as _;
use mixdog_core_session::session::thread_switches::retell_tool_list;
use mixdog_tools::policy::SessionSurface;

use super::*;
use crate::run_host::route_surface::AiRouteFacts;
use crate::run_host::turn_reminders::deferred::notice;

struct Def {
    spec: ToolSpec,
    server: Option<&'static str>,
}

#[async_trait]
impl Tool for Def {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    fn agent_spec(&self) -> Option<&ToolSpec> {
        Some(&self.spec)
    }
    fn stored(&self) -> StoredTool {
        match self.server {
            Some(server) => StoredTool::mcp(self.spec.definition(), server, None),
            None => StoredTool::builtin(self.spec.definition()),
        }
    }
    async fn call(&self, _: &ToolContext, _: Value) -> ToolOutcome {
        unreachable!("no call is run here")
    }
}

/// `name` as `build` defines it: its description, and the argument it takes.
fn def(name: &str, build: &str, reads: bool) -> Arc<dyn Tool> {
    Arc::new(Def {
        spec: ToolSpec {
            name: name.into(),
            title: None,
            trigger: None,
            public: true,
            aliases: Vec::new(),
            description: format!("{name} of {build}."),
            input_schema: json!({ "type": "object", "properties": { build: { "type": "string" } }, "required": [build] }),
            annotations: ToolAnnotations { read_only_hint: Some(reads), ..ToolAnnotations::default() },
            parallel_safe: true,
            exclusive_with: Vec::new(),
        },
        server: name.starts_with("mcp__").then_some("srv"),
    })
}

type Pool = Vec<Arc<dyn Tool>>;

fn pool(names: &[&str], build: &str) -> Pool {
    names.iter().map(|name| def(name, build, !matches!(*name, "edit" | "shell" | "scribe"))).collect()
}

struct Servers(Mutex<Pool>);
impl SessionMcp for Servers {
    fn tools(&self, _: Option<&str>, _: &std::path::Path) -> Pool {
        self.0.lock().expect("servers").clone()
    }
}

struct Registry(Pool);
impl ToolSurfaceHost for Registry {
    fn bridge_tools(&self) -> Vec<Value> {
        bridge_docs(&self.0)
    }
    fn mcp_server_instructions(&self, _: Option<&str>) -> Value {
        json!({})
    }
    fn defined(&self, name: &str) -> bool {
        name.starts_with("mcp__") || self.0.iter().any(|tool| tool.spec().name == name)
    }
}

/// The provider's cache as the test says it is.
#[derive(Default)]
struct Cache {
    lapsed: AtomicBool,
    moved: AtomicBool,
    now: AtomicI64,
}
impl Clock for Cache {
    fn now_ms(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }
}
#[async_trait]
impl SentPrefix for Cache {
    fn now_ms(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }
    fn lapsed(&self, _: &Header) -> bool {
        self.lapsed.load(Ordering::SeqCst)
    }
    async fn account_moved(&self, _: &ThreadId, _: &Header) -> bool {
        self.moved.load(Ordering::SeqCst)
    }
}

/// A prompt that carries the core memory as it stands.
struct Memory(Mutex<&'static str>);
impl Memory {
    fn sections(&self) -> OwnedSections {
        OwnedSections { core_memory: (*self.0.lock().expect("memory")).to_owned(), ..OwnedSections::default() }
    }
}
#[async_trait]
impl PromptRebuild for Memory {
    async fn rebuild(&self, request: RebuildRequest) -> Result<SessionPrompt, String> {
        let sections = self.sections();
        Ok(SessionPrompt {
            blocks: SystemBlocks {
                base: Some(format!("base without {:?}", request.denied)),
                stable: Some("stable".into()),
                core: Some(sections.core_memory.clone()),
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
        Ok(Some(self.sections()))
    }
}

/// One running core over the stored conversation: a restart is another one over the same store.
struct Core {
    host: Arc<LeadSurfaceHost>,
    store: Arc<Store>,
    pool: Pool,
    gates: Arc<ScriptedGates>,
    servers: Arc<Servers>,
    cache: Arc<Cache>,
    memory: Arc<Memory>,
}

const THREAD: &str = "t-held";

impl Core {
    fn new(store: Arc<Store>, pool: Pool) -> Self {
        let gates = ScriptedGates::new(GateSnapshot::default());
        let servers = Arc::new(Servers(Mutex::new(Vec::new())));
        let cache = Arc::new(Cache::default());
        let memory = Arc::new(Memory(Mutex::new("the user likes tea")));
        let sources = SurfaceSources {
            mode: "lead".into(),
            pool: pool.clone(),
            agent_tools: HashSet::new(),
            mcp: servers.clone(),
            scopes: Arc::new(Scopes),
            cwd: PathBuf::new(),
            routes: Arc::new(Routes),
            feature_denied: gates.clone(),
            connectors: Arc::new(NoConnectors),
            orchestration_mode: Arc::new(String::new),
            hidden_agent: Arc::new(|_| false),
            prompt: memory.clone(),
            skills: Arc::new(NoSkills),
            tool_host: Arc::new(Registry(pool.clone())),
            clock: cache.clone(),
            sent_prefix: cache.clone(),
            threads: store.clone(),
            messages: Arc::new(NoMessages),
            live: Arc::new(NoneLive),
            workflow: Arc::new(PlainWorkflow),
            config_revision: Arc::new(|| 1),
            surface_generation: SurfaceGeneration::default(),
        };
        Self { host: Arc::new(LeadSurfaceHost::new(sources).expect("host")), store, pool, gates, servers, cache, memory }
    }

    async fn facts(&self, dir: &tempfile::TempDir) -> AiRouteFacts {
        let skills = Arc::new(NoSkills);
        AiRouteFacts {
            catalog: crate::run_host::compaction_world::tests::cold_catalog(dir.path()).await,
            agent_window: Arc::new(|_, _| None),
            surface_host: Arc::new(Registry(self.pool.clone())),
            clock: Arc::new(Now),
            prepare_tools: Arc::new(crate::run_host::resume_tools::ResumeTools {
                pool: self.pool.clone(),
                mcp: self.servers.clone(),
                skills,
                policy: Arc::new(crate::run_host::rules::ConfigRulesPolicy),
            }),
            hidden_agent: Arc::new(|_| false),
            scopes: Arc::new(Scopes),
            resumed_surface: self.host.clone(),
            sent_prefix: self.cache.clone(),
        }
    }

    /// The conversation moved to another route by this core, as a fallback inside a turn writes it.
    async fn hop(&self, (provider, model): (&str, &str)) {
        use mixdog_core_session::session::route_session::RouteChange as _;
        let dir = tempfile::tempdir().expect("dir");
        let change = crate::run_host::route_change::RunHostRouteChange::new(Arc::new(self.facts(&dir).await), self.cache.clone());
        let previous = self.header();
        let route = json!({ "provider": provider, "model": model }).as_object().cloned().expect("a route");
        let lookups = change.lookups(&previous, &route).await;
        let mut header = previous.clone();
        header.extend(route.clone());
        let written = change.route_change(&header, &route, &previous, true, &lookups);
        *self.store.0.lock().expect("store") = with_change(header, written);
    }

    /// The conversation resumed by this core, as a session's open does it.
    async fn resume(&self) {
        let dir = tempfile::tempdir().expect("dir");
        let facts = self.facts(&dir).await;
        let header = self.header();
        if let Some(change) = facts.refreshed(&ThreadId::from(THREAD), &header).await {
            *self.store.0.lock().expect("store") = with_change(header, change);
        }
    }

    fn header(&self) -> Header {
        self.store.0.lock().expect("store").clone()
    }

    fn set(&self, key: &str, value: Value) {
        self.store.0.lock().expect("store").insert(key.into(), value);
    }

    /// A turn's start and what it carries: the bytes its request leads with, and the notice of the tool list.
    async fn turn(&self) -> (String, String) {
        let header = self.host.reconcile(&ThreadId::from(THREAD), true).await.expect("the turn start");
        let told = notice(&header).map(|notice| notice.content).unwrap_or_default();
        let bytes = self.request().await;
        // Sent and acknowledged.
        let mut store = self.store.0.lock().expect("store");
        store.shift_remove("pendingDeferredToolDelta");
        store.insert("lastProviderSendAt".into(), json!(1));
        store.shift_remove("routeChangedAt");
        (bytes, told)
    }

    async fn sent_tools(&self) -> Vec<mixdog_core_api::domain::provider::ToolDefinition> {
        let header = self.header();
        let builder = SessionToolBuilder::new(self.pool.clone(), self.servers.clone(), Arc::new(NoSkills)).expect("builder");
        let built = builder.tools(&header, &SessionSurface::from_header(&header, Vec::new())).await.expect("tools");
        let definitions = ToolSet::with_builtins(built.tools, built.builtins).for_agent(built.agent).definitions();
        crate::run_host::context_world::snapshot_tools(&header, definitions, Vec::new(), &clean(header.get("provider")))
    }

    async fn request(&self) -> String {
        format!("{:?}\n{:?}", SystemBlocks::from_header(&self.header()).node_messages(), self.sent_tools().await)
    }

    fn listed(&self) -> Vec<String> {
        names(&self.header(), "tools")
    }
}

const BUILT_INS: [&str; 7] = ["read", "grep", "shell", "load_tool", "call_tool", "task", "worktree"];

/// A conversation seeded and sent by the build `v1`, whose cache the provider still holds.
async fn sent_by_v1(route: (&str, &str), marks: Value) -> Core {
    let core = Core::new(Arc::new(Store(Mutex::new(Header::new()))), pool(&[&BUILT_INS[..], &["machine", "scribe"]].concat(), "v1"));
    *core.servers.0.lock().expect("servers") = vec![def("mcp__srv__echo", "v1", true)];
    let mut header = json!({
        "id": THREAD, "provider": route.0, "model": route.1, "toolMode": "lead", "toolSpec": "full", "callerDisallowedTools": [],
        "toolLoadingOverrides": { "mcp__srv__echo": "eager", "machine": "eager" },
    })
    .as_object()
    .cloned()
    .expect("header");
    header.extend(marks.as_object().cloned().expect("marks"));
    let agent = header.get("owner").is_some();
    let docs: Vec<Value> = core.pool.iter().chain(core.servers.0.lock().expect("servers").iter()).map(|tool| session_doc(&core.pool, tool)).collect();
    header.insert("tools".into(), Value::Array(docs));
    let mut session = Value::Object(header);
    session["messages"] = json!([]);
    let options = ApplyOptions { provider: Some(route.0.into()), model: Some(route.1.into()), disallowed: Vec::new() };
    core.host.surface().apply(&mut session, if agent { "full" } else { "lead" }, &[], &options);
    let mut header = session.as_object().cloned().expect("header");
    header.shift_remove("messages");
    let sections = core.memory.sections();
    header.extend(
        json!({
            "promptIdentity": {}, "bp3EnvSplit": true, "promptBase": "base", "promptStable": "stable",
            "bp3CoreContext": sections.core_memory, "promptEnv": "env", "promptSettings": sections.record(),
            "deferredMcpToolNames": ["mcp__srv__echo"], "lastProviderSendAt": 1,
        })
        .as_object()
        .cloned()
        .expect("prompt"),
    );
    *core.store.0.lock().expect("store") = header;
    core.turn().await;
    core
}

/// The routes a tool list goes out on: Anthropic's and OpenAI's own deferred tools, and the bridge.
const ROUTES: [(&str, &str); 3] = [("anthropic-oauth", "claude-opus-5-5"), ("openai-oauth", "gpt-5"), ("xai", "grok")];

/// The core of the next build: `machine` and the deferred `scribe` retired, every definition changed, `recall` new.
fn updated(from: &Core) -> Core {
    let next = Core::new(from.store.clone(), pool(&[&BUILT_INS[..], &["recall"]].concat(), "v2"));
    *next.servers.0.lock().expect("servers") = from.servers.0.lock().expect("servers").clone();
    next
}

#[tokio::test]
async fn an_app_update_leaves_a_live_prefix_as_it_was_sent_and_tells_the_model_once() {
    for route in ROUTES {
        for owner in [json!({}), json!({ "owner": "agent", "agent": "worker" })] {
            let old = sent_by_v1(route, owner.clone()).await;
            let sent = old.request().await;
            assert!(sent.contains("grep of v1") && sent.contains("machine of v1"), "{sent}");

            let new = updated(&old);
            new.resume().await;
            assert_eq!(new.request().await, sent, "{route:?} {owner}: the resume");
            let (bytes, told) = new.turn().await;
            assert_eq!(bytes, sent, "{route:?} {owner}: the first turn after the update");
            for line in ["- recall", "- machine", "- scribe", "Changed tools", "- grep"] {
                assert!(told.contains(line), "{route:?} {owner}: {line} of {told}");
            }
            assert!(names(&new.header(), "deferredLateToolCatalog").contains(&"recall".to_owned()), "a new tool is offered as deferred");
            let surface = SessionSurface::from_header(&new.header(), Vec::new());
            assert!(surface.outdated_tools.contains(&"grep".to_owned()), "a call by the old schema is checked");

            let (bytes, told) = new.turn().await;
            assert_eq!((bytes.as_str(), told.as_str()), (sent.as_str(), ""), "{route:?} {owner}: told once");
        }
    }
}

/// Every moment the cache is lost anyway takes the current list in, and nothing the list says itself is told.
#[tokio::test]
async fn the_current_list_goes_in_where_the_cache_is_lost_anyway() {
    type Break = fn(&Core);
    let breaks: [(&str, Break); 4] = [
        ("compaction", |core| core.set("compactionFoldPending", json!(true))),
        ("expiry", |core| core.cache.lapsed.store(true, Ordering::SeqCst)),
        ("account switch", |core| core.cache.moved.store(true, Ordering::SeqCst)),
        ("route switch", |core| core.set("routeChangedAt", json!(2))),
    ];
    for route in ROUTES {
        for identity in [true, false] {
            for (case, lose) in breaks {
                let old = sent_by_v1(route, json!({})).await;
                let new = updated(&old);
                if !identity {
                    new.store.0.lock().expect("store").shift_remove("promptIdentity");
                }
                new.turn().await;
                assert!(new.listed().contains(&"machine".to_owned()));
                lose(&new);
                let (bytes, told) = new.turn().await;
                let context = format!("{route:?} {case} identity={identity}");
                assert!(bytes.contains("grep of v2") && !bytes.contains("grep of v1"), "{context}: {bytes}");
                assert!(!new.listed().contains(&"machine".to_owned()), "{context}");
                assert!(!told.contains("Changed tools") && !told.contains("machine"), "{context}: {told}");
                assert!(new.header().get(TOOL_LIST_OWED).is_none(), "{context}");

                new.cache.lapsed.store(false, Ordering::SeqCst);
                new.cache.moved.store(false, Ordering::SeqCst);
                let (again, told) = new.turn().await;
                assert_eq!((again, told.as_str()), (bytes, ""), "{context}: the new list is held in its turn");
            }
        }
    }
}

/// The fold a running turn's compaction takes replaces the list for the request after it.
#[tokio::test]
async fn a_compaction_inside_a_turn_takes_the_current_list() {
    let old = sent_by_v1(ROUTES[0], json!({})).await;
    let new = updated(&old);
    new.turn().await;
    new.set("compactionFoldPending", json!(true));
    let folded = new.host.fold_compacted(&ThreadId::from(THREAD)).await.expect("fold").expect("a header");
    assert!(new.request().await.contains("grep of v2") && !names(&folded, "tools").contains(&"machine".to_owned()));
}

#[tokio::test]
async fn a_tool_switched_off_stays_listed_refused_and_told_until_the_cache_is_lost() {
    for route in ROUTES {
        let core = sent_by_v1(route, json!({})).await;
        let sent = core.request().await;
        core.gates.set(GateSnapshot { harness: vec!["grep".into()], ..GateSnapshot::default() });
        let live = SessionSurface { live_harness_disabled: Some(vec!["grep".into()]), ..SessionSurface::from_header(&core.header(), Vec::new()) };
        assert!(live.refusal("grep", None).is_some(), "refused before any turn start took the change");

        let (bytes, told) = core.turn().await;
        assert_eq!(bytes, sent, "{route:?}");
        assert!(told.contains("Removed deferred tools") && told.contains("- grep"), "{told}");
        assert!(SessionSurface::from_header(&core.header(), Vec::new()).refusal("grep", None).is_some());
        assert_eq!(core.turn().await, (sent.clone(), String::new()), "{route:?}: told once");

        // The turns that told it are rewound: it is told again.
        let change = retell_tool_list(&core.header()).expect("something is owed");
        *core.store.0.lock().expect("store") = with_change(core.header(), change);
        let (bytes, told) = core.turn().await;
        assert_eq!(bytes, sent);
        assert!(told.contains("- grep"), "{told}");

        core.set("compactionFoldPending", json!(true));
        let (bytes, told) = core.turn().await;
        assert!(!core.listed().contains(&"grep".to_owned()) && bytes.contains("grep\\\""), "the prompt is composed without it: {bytes}");
        assert_eq!(told, "");

        // Switched on again it is offered at once, as a tool that joined late.
        let folded = core.request().await;
        core.gates.set(GateSnapshot::default());
        let (bytes, told) = core.turn().await;
        assert_eq!(bytes, folded, "{route:?}");
        assert!(told.contains("Added deferred tools") && told.contains("- grep"), "{told}");
        assert!(SessionSurface::from_header(&core.header(), Vec::new()).refusal("grep", None).is_none());
    }
}

#[tokio::test]
async fn a_servers_changed_schema_waits_for_the_cache_and_is_told_once() {
    for route in ROUTES {
        let core = sent_by_v1(route, json!({})).await;
        let sent = core.request().await;
        assert!(sent.contains("mcp__srv__echo of v1"), "{sent}");
        *core.servers.0.lock().expect("servers") = vec![def("mcp__srv__echo", "v2", true)];
        // The change arrives between two requests of a running turn.
        core.host.refresh_mcp(&ThreadId::from(THREAD)).await.expect("the request boundary");
        assert_eq!(core.request().await, sent, "{route:?}");
        let (bytes, told) = core.turn().await;
        assert_eq!(bytes, sent, "{route:?}");
        assert!(told.contains("Changed tools") && told.contains("- mcp__srv__echo"), "{told}");
        assert_eq!(core.turn().await, (sent.clone(), String::new()), "{route:?}: told once");
        assert!(SessionSurface::from_header(&core.header(), Vec::new()).outdated_tools.contains(&"mcp__srv__echo".to_owned()));

        core.set("compactionFoldPending", json!(true));
        let (bytes, told) = core.turn().await;
        assert!(bytes.contains("mcp__srv__echo of v2") && !bytes.contains("mcp__srv__echo of v1"), "{route:?}: {bytes}");
        assert_eq!(told, "");
    }
}

/// What a turn leads with is decided as it starts: neither the seven days nor the cache's end moves it between two requests.
#[tokio::test]
async fn time_that_runs_out_inside_a_turn_waits_for_the_next() {
    type Lapse = fn(&Core);
    let limit: Lapse = |core| core.cache.now.store(8 * 24 * 3_600_000, Ordering::SeqCst);
    let expiry: Lapse = |core| core.cache.lapsed.store(true, Ordering::SeqCst);
    for route in ROUTES {
        // `renewed`: the cache was gone as the turn started, as a model's that caches nothing always is.
        for (case, run_out, renewed) in [("limit", limit, false), ("expiry", expiry, false), ("no cache", expiry, true)] {
            let new = updated(&sent_by_v1(route, json!({})).await);
            new.turn().await;
            if renewed {
                run_out(&new);
            }
            let thread = ThreadId::from(THREAD);
            let boundary = async || {
                let migrated = new.host.migrate_exposure_with_pending(&thread, false).await.expect("the request boundary");
                new.host.refresh_mcp(&thread).await.expect("the request boundary");
                (migrated.is_some(), new.request().await)
            };
            new.host.reconcile(&thread, true).await.expect("the turn start");
            let (_, sent) = boundary().await;
            assert_eq!(sent.contains("load_tool of v2"), renewed, "{route:?} {case}: {sent}");
            run_out(&new);
            *new.servers.0.lock().expect("servers") = vec![def("mcp__srv__echo", "v3", true)];
            assert_eq!(boundary().await, (false, sent), "{route:?} {case}");
            assert!(new.turn().await.0.contains("mcp__srv__echo of v3"), "{route:?} {case}: the next turn");
        }
    }
}

/// A front held over an update is left with its route in the middle of a turn: the destination is sent tools and prompt in
/// its own form, every one of them can be called, and so is the route it returns to. The next turn sends what was sent.
#[tokio::test]
async fn a_held_front_is_converted_for_the_route_a_turn_falls_back_to() {
    use crate::run_host::tool_exposure::TOOL_BRIDGE_GUIDANCE;
    let [anthropic, openai, bridge] = ROUTES;
    let thread = ThreadId::from(THREAD);
    for (from, to) in [(anthropic, bridge), (openai, bridge), (bridge, anthropic), (anthropic, openai), (openai, anthropic)] {
        for owner in [json!({}), json!({ "owner": "agent", "agent": "worker" })] {
            let core = updated(&sent_by_v1(from, owner.clone()).await);
            core.resume().await;
            let (held, _) = core.turn().await;
            assert!(held.contains("grep of v1"), "{held}");
            core.host.reconcile(&thread, true).await.expect("the turn start");
            for (at, route) in [(10, to), (20, from)] {
                let context = format!("{from:?} -> {to:?} {owner}, now on {route:?}");
                core.cache.now.store(at, Ordering::SeqCst);
                core.hop(route).await;
                core.host.migrate_exposure_with_pending(&thread, false).await.expect("the request boundary");
                core.host.refresh_mcp(&thread).await.expect("the request boundary");

                let (sent, tools) = (core.request().await, core.sent_tools().await);
                let listed: Vec<&str> = tools.iter().map(|tool| tool.name.as_str()).collect();
                assert_eq!(listed.iter().collect::<HashSet<_>>().len(), listed.len(), "{context}: {listed:?}");
                assert_eq!(listed.contains(&"call_tool"), route == bridge, "{context}: {listed:?}");
                assert!(listed.contains(&"load_tool"), "{context}: {listed:?}");
                assert!(route != bridge || tools.iter().all(|tool| !tool.defer_loading), "{context}: a native deferred tool on the bridge");
                let blocks = SystemBlocks::from_header(&core.header()).node_messages();
                let prompt: String = blocks.iter().filter_map(|block| block["content"].as_str()).collect();
                assert_eq!(prompt.matches(TOOL_BRIDGE_GUIDANCE).count(), usize::from(route == bridge), "{context}: {prompt}");
                let surface = SessionSurface::from_header(&core.header(), Vec::new());
                for name in listed.iter().filter(|name| **name != "call_tool" && core.pool.iter().any(|tool| tool.spec().name == **name)) {
                    assert!(surface.refusal(name, None).is_none(), "{context}: {name}");
                }

                core.set("lastProviderSendAt", json!(at + 1));
                core.host.reconcile(&thread, true).await.expect("the next turn");
                assert_eq!(core.request().await, sent, "{context}: the next turn");
            }
        }
    }
}

/// A bridge session an earlier build left without its guidance gets it back with the next route change.
#[tokio::test]
async fn a_bridge_prompt_that_lost_its_guidance_is_repaired_by_a_route_change() {
    use crate::run_host::tool_exposure::TOOL_BRIDGE_GUIDANCE;
    for owner in [json!({}), json!({ "owner": "agent", "agent": "worker" })] {
        let core = sent_by_v1(ROUTES[2], owner.clone()).await;
        core.set("promptStable", json!("stable"));
        core.hop(("gemini", "gemini-3-pro")).await;
        assert_eq!(core.header()["promptStable"].as_str().expect("text").matches(TOOL_BRIDGE_GUIDANCE).count(), 1, "{owner}");
    }
}

/// Whatever writes the prompt anew while a bridge session stands on a native route, each request on the bridge carries the
/// roster and the guidance once, and none on the native route carries the guidance.
#[tokio::test]
async fn a_return_to_the_bridge_brings_its_guidance_back_whatever_happened_in_between() {
    use crate::run_host::tool_exposure::TOOL_BRIDGE_GUIDANCE;
    type Between = fn(&Core);
    let folds: [(&str, Between); 4] = [
        ("nothing", |_| {}),
        ("compaction", |core| core.set("compactionFoldPending", json!(true))),
        ("expiry", |core| core.cache.lapsed.store(true, Ordering::SeqCst)),
        ("emptied memory", |core| *core.memory.0.lock().expect("memory") = ""),
    ];
    let [anthropic, openai, bridge] = ROUTES;
    let thread = ThreadId::from(THREAD);
    for owner in [json!({}), json!({ "owner": "agent", "agent": "worker" })] {
        for native in [anthropic, openai] {
            for (case, fold) in folds {
                let core = updated(&sent_by_v1(bridge, owner.clone()).await);
                for (step, route) in [native, bridge, native, bridge].into_iter().enumerate() {
                    let at = 10 * (step as i64 + 1);
                    core.cache.now.store(at, Ordering::SeqCst);
                    core.hop(route).await;
                    for turn in ["hop", "next", "after"] {
                        let context = format!("{owner} {native:?} {case}: step {step}, {turn}");
                        core.host.migrate_exposure_with_pending(&thread, false).await.expect("the request boundary");
                        core.host.refresh_mcp(&thread).await.expect("the request boundary");
                        let blocks = SystemBlocks::from_header(&core.header()).node_messages();
                        let prompt: String = blocks.iter().filter_map(|block| block["content"].as_str()).collect();
                        let on_bridge = usize::from(route == bridge);
                        assert_eq!(prompt.matches(TOOL_BRIDGE_GUIDANCE).count(), on_bridge, "{context}: {prompt}");
                        assert_eq!(prompt.matches("<tool-bridge>").count(), on_bridge, "{context}: {prompt}");
                        let rosters = prompt.matches("<available-deferred-tools>").count();
                        assert!(rosters == 1 || (rosters == 0 && route != bridge), "{context}: {prompt}");
                        core.set("lastProviderSendAt", json!(at + 1));
                        fold(&core);
                        core.host.reconcile(&thread, true).await.expect("the turn start");
                        core.cache.lapsed.store(false, Ordering::SeqCst);
                    }
                }
            }
        }
    }
}

/// `readonly` narrows what runs at once and the list later; a restart in between changes nothing of that.
#[tokio::test]
async fn read_only_mode_refuses_at_once_and_keeps_the_sent_list() {
    let core = sent_by_v1(ROUTES[0], json!({})).await;
    let sent = core.request().await;
    core.set("toolMode", json!("readonly"));
    let refused = |core: &Core| SessionSurface::from_header(&core.header(), Vec::new()).deferred_call_refusal("shell", &ToolAnnotations::default());
    assert!(refused(&core).is_some());
    let restarted = Core::new(core.store.clone(), core.pool.clone());
    *restarted.servers.0.lock().expect("servers") = core.servers.0.lock().expect("servers").clone();
    restarted.resume().await;
    let (bytes, told) = restarted.turn().await;
    assert_eq!(bytes, sent);
    assert!(told.contains("- shell") && told.contains("- scribe"), "{told}");
    assert!(refused(&restarted).is_some(), "the held list opens nothing");
    restarted.set("compactionFoldPending", json!(true));
    restarted.turn().await;
    assert!(!restarted.listed().contains(&"shell".to_owned()));
    assert_eq!(restarted.turn().await.1, "", "a list built in read-only mode names what it refuses");

    // Back in full mode the tools the read-only list lacks are offered at once.
    restarted.set("toolMode", json!("full"));
    let narrowed = restarted.request().await;
    let (bytes, _) = restarted.turn().await;
    assert_eq!(bytes, narrowed);
    assert!(refused(&restarted).is_none());
}

/// Emptied core memory is told as any other change of it is; the prompt that still holds it is rebuilt with the cache.
#[tokio::test]
async fn an_emptied_core_memory_is_told_and_leaves_the_live_prompt() {
    let core = sent_by_v1(ROUTES[0], json!({})).await;
    let sent = core.request().await;
    *core.memory.0.lock().expect("memory") = "";
    assert_eq!(core.turn().await.0, sent);
    let told = core.header()["promptSettingsNotice"]["content"].as_str().expect("a notice").to_owned();
    assert!(told.contains("Core memory is now empty"), "{told}");
    core.cache.lapsed.store(true, Ordering::SeqCst);
    assert!(!core.turn().await.0.contains("the user likes tea"));
    assert!(core.header().get("promptSettingsNotice").is_none(), "the prompt says it now");
}

/// Another route or account is never sent a prompt that reads otherwise now, though every tool still matches.
#[tokio::test]
async fn a_changed_prompt_does_not_follow_the_conversation_to_another_route() {
    for account in [false, true] {
        for now in ["", "the user likes coffee"] {
            let core = sent_by_v1(ROUTES[0], json!({})).await;
            *core.memory.0.lock().expect("memory") = now;
            core.turn().await;
            assert!(core.header().get(TOOL_LIST_OWED).is_none());
            if account {
                core.cache.moved.store(true, Ordering::SeqCst);
            } else {
                core.set("routeChangedAt", json!(2));
            }
            let (bytes, _) = core.turn().await;
            assert!(!bytes.contains("the user likes tea") && bytes.contains(now), "account={account}: {bytes}");
        }
    }
}

/// A deferred tool that is gone is told and owed though every listed tool still matches.
#[tokio::test]
async fn a_retired_deferred_tool_is_told_where_the_list_itself_matches() {
    let old = sent_by_v1(ROUTES[0], json!({})).await;
    let new = Core::new(old.store.clone(), pool(&[&BUILT_INS[..], &["machine"]].concat(), "v1"));
    *new.servers.0.lock().expect("servers") = old.servers.0.lock().expect("servers").clone();
    new.resume().await;
    let (_, told) = new.turn().await;
    assert!(told.contains("Removed deferred tools") && told.contains("- scribe"), "{told}");
    assert!(new.header().contains_key(TOOL_LIST_OWED));
    assert_eq!(new.turn().await.1, "", "told once");
}

/// A front that differs is renewed seven days after it first did, whatever is sent or changed meanwhile.
#[tokio::test]
async fn a_front_that_differs_is_held_seven_days_at_most() {
    const DAY: i64 = 24 * 3_600_000;
    for mut marks in [json!({}), json!({ "owner": "agent", "agent": "worker" })] {
        marks["frontBuild"] = json!(mixdog_rt::app_version());
        let core = sent_by_v1(ROUTES[1], marks).await;
        let sent = core.request().await;
        *core.memory.0.lock().expect("memory") = "";
        for day in 1..=7 {
            core.cache.now.store(day * DAY, Ordering::SeqCst);
            assert_eq!(core.turn().await.0, sent, "day {day}");
            core.gates.set(GateSnapshot { harness: vec![if day % 2 == 0 { "grep" } else { "task" }.into()], ..GateSnapshot::default() });
        }
        core.cache.now.store(8 * DAY, Ordering::SeqCst);
        let (renewed, _) = core.turn().await;
        assert!(!renewed.contains("the user likes tea") && !core.listed().contains(&"task".to_owned()), "{renewed}");
        core.cache.now.store(9 * DAY, Ordering::SeqCst);
        assert_eq!(core.turn().await.0, renewed);
    }
}

/// A new conversation is stamped as it is made: its first turn may load the tool and an update may follow it.
#[tokio::test]
async fn a_new_conversation_records_what_a_later_build_needs() {
    use mixdog_ai::providers::action_input::advertise_action_input_union;
    let nested = json!({ "type": "object", "properties": {
        "action": { "type": "string", "enum": ["look"] },
        "input": { "type": "object", "anyOf": [{ "title": "look", "type": "object", "properties": { "seeded": { "type": "string" } } }] },
    } });
    let screen =
        Arc::new(Def { spec: ToolSpec { input_schema: advertise_action_input_union(&nested), ..def("screen", "v1", true).spec().clone() }, server: None });
    let tools: Pool = pool(&BUILT_INS, "v1").into_iter().chain([screen as Arc<dyn Tool>]).collect();
    let core = Core::new(Arc::new(Store(Mutex::new(Header::new()))), tools);
    let header = |value: Value| value.as_object().cloned().expect("header");
    let lead = core.host.seed(&ThreadId::from(THREAD), &header(json!({ "toolSpec": "full" }))).await.expect("a lead");
    let agent =
        core.host.seed_agent(&ThreadId::from("t-agent"), &header(json!({ "owner": "agent", "agent": "worker", "toolSpec": "full" }))).await.expect("an agent");
    for seeded in [lead, agent] {
        assert_eq!(seeded["actionInputUnions"], json!([nested]));
        assert_eq!(seeded["frontBuild"], json!(mixdog_rt::app_version()));
    }
}

/// A fork of a conversation reads its source's cache: it leads with the same bytes, and is told what the source was not.
#[tokio::test]
async fn a_fork_of_a_live_conversation_keeps_its_sources_prefix() {
    let old = sent_by_v1(ROUTES[0], json!({})).await;
    let sent = old.request().await;
    let new = updated(&old);
    let mut fork = new.header();
    fork.shift_remove("lastProviderSendAt");
    fork.insert("prefixSentAt".into(), json!(1));
    let composed = new.host.compose_unstored(&ThreadId::from("t-fork"), fork).await.expect("composed");
    *new.store.0.lock().expect("store") = composed;
    let (bytes, told) = new.turn().await;
    assert_eq!(bytes, sent);
    assert!(told.contains("- machine"), "{told}");
}

/// The tools and system blocks of `core`'s next request as the Anthropic codec writes them, hashed as every build records
/// them of what it sent (`providerPrefixBaseline`).
async fn sent_print(core: &Core) -> Value {
    use mixdog_ai::providers::anthropic::{AnthropicCodec, AnthropicConfig, Flavor, prefix_trace};
    use mixdog_core_api::domain::provider::{Content, Message, ModelRequest, RequestOptions, Role, WireCodec as _};

    let mut messages = SystemBlocks::from_header(&core.header()).messages();
    messages.push(Message::new(Role::User, Content::Text("go on".into())));
    let request = ModelRequest { model: clean(core.header().get("model")), messages, tools: core.sent_tools().await, options: RequestOptions::default() };
    let codec = AnthropicCodec::new(Flavor::OAuth, AnthropicConfig::new(Arc::new(|_: &str| None)));
    let body = codec.encode(&request).expect("a request").body;
    let print = prefix_trace::fingerprint(&serde_json::from_slice(&body).expect("a body")).persistable();
    json!({ "tools": print["tools"], "system": print["system"] })
}

/// A session as 1.5.9 left it, opened by a build whose every definition is another, with a tool less and one more.
async fn opened_after_1_5_9(stored: Header) -> Core {
    let mut known: Vec<String> =
        ["tools", "deferredToolCatalog"].iter().flat_map(|key| names(&stored, key)).filter(|name| !name.starts_with("mcp__")).collect();
    known.sort();
    known.dedup();
    known.retain(|name| name != "todo");
    known.push("brand_new".into());
    let core = Core::new(Arc::new(Store(Mutex::new(stored))), pool(&known.iter().map(String::as_str).collect::<Vec<_>>(), "v2"));
    core.resume().await;
    core
}

/// The first case of an update: the stored record is 1.5.9's own (its prompt but for the built-in rules replaced), and what
/// its first request must repeat is the hash 1.5.9 took of the request it sent.
#[tokio::test]
async fn a_session_1_5_9_wrote_sends_the_bytes_1_5_9_sent() {
    let stored: Header = serde_json::from_str(include_str!("sent_by_1_5_9.json")).expect("the record");
    let sent = stored["providerPrefixBaseline"].clone();
    let core = opened_after_1_5_9(stored.clone()).await;
    let first = core.host.reconcile(&ThreadId::from(THREAD), true).await.expect("the turn start");
    let print = sent_print(&core).await;
    assert_eq!(print["tools"], sent["tools"]);
    assert_eq!(print["system"][1], sent["system"][1], "the built-in rules");
    assert_eq!(SystemBlocks::from_header(&first), SystemBlocks::from_header(&stored));
    let told = notice(&first).expect("the update is told").content;
    for line in ["- brand_new", "- todo", "Changed tools", "- grep"] {
        assert!(told.contains(line), "{line} of {told}");
    }
}

/// A list this build cannot serve is not held: built for another exposure, or a bridge without its own tools.
#[tokio::test]
async fn a_list_the_build_cannot_serve_is_rebuilt_at_once() {
    let native = sent_by_v1(ROUTES[1], json!({})).await;
    native.set("provider", json!("xai"));
    native.set("model", json!("grok"));
    let bridge = sent_by_v1(ROUTES[2], json!({})).await;
    let kept: Vec<Value> = bridge.header()["tools"].as_array().expect("tools").iter().filter(|tool| tool_name(tool) != "call_tool").cloned().collect();
    bridge.set("tools", Value::Array(kept));
    for core in [native, bridge] {
        assert!(sent_list::unservable(&core.header(), &Registry(core.pool.clone())));
        core.resume().await;
        assert!(core.listed().contains(&"call_tool".to_owned()), "{:?}", core.listed());
    }
}
