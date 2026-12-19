//! Expected skill messages replay `mixdog-mcp/tests/golden/skillprep.mjs`.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use async_trait::async_trait;
use mixdog_agent::env::GateCall;
use mixdog_agent::env::GateDecision;
use mixdog_agent::env::SkillSelector;
use mixdog_agent::env::ToolGate;
use mixdog_agent::message::AgentMessage;
use mixdog_agent::message::Source;
use mixdog_agent::tools::ToolEnv;
use mixdog_core::run_host::hooks::PostToolAnswer;
use mixdog_core::run_host::hooks::PostToolDispatch;
use mixdog_core::run_host::hooks::PostToolEvent;
use mixdog_core::run_host::mcp_seams::AllowAllActions;
use mixdog_core::run_host::mcp_seams::BusPostToolDispatch;
use mixdog_core::run_host::mcp_seams::CatalogSkillsListed;
use mixdog_core::run_host::mcp_seams::ConfigAllowAll;
use mixdog_core::run_host::mcp_seams::ContactBots;
use mixdog_core::run_host::mcp_seams::ExplicitSkillSelector;
use mixdog_core::run_host::mcp_seams::HostGateEnv;
use mixdog_core::run_host::mcp_seams::McpAwareResolver;
use mixdog_core::run_host::mcp_seams::UnattendedRuns;
use mixdog_core::run_host::session_tools::SkillsListed;
use mixdog_core_api::domain::mock::MockApprovalGate;
use mixdog_core_api::domain::mock::MockFileService;
use mixdog_core_api::domain::mock::MockProcessManager;
use mixdog_core_api::domain::mock::MockProgress;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::tool::FollowUpMessage;
use mixdog_core_api::domain::tool::SurfaceKind;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolAnnotations;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolErrorCode;
use mixdog_core_api::domain::tool::ToolIo;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolOutput;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_core_ports::ports::gate::GateEnv;
use mixdog_core_ports::ports::gate::GateRun;
use mixdog_mcp::McpHub;
use mixdog_mcp::McpIo;
use mixdog_mcp::hook_bus::HookBus;
use mixdog_mcp::hook_bus::HookCommon;
use mixdog_mcp::result::OutputPolicy;
use mixdog_mcp::skill_catalog::SkillCatalog;
use mixdog_mcp::skill_select::SkillNames;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ThreadId;
use mixdog_protocol::TurnId;
use mixdog_store::schema::record::Header;
use mixdog_tools::policy::RunKind;
use mixdog_tools::policy::ToolResolver;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

struct Names {
    available: HashSet<String>,
    fail: bool,
}

#[async_trait]
impl SkillNames for Names {
    async fn names(&self, _: &Path) -> Result<HashSet<String>, String> {
        if self.fail { Err("the catalog is unreadable".to_owned()) } else { Ok(self.available.clone()) }
    }
}

/// A `Skill` tool that answers each skill with the golden's fixed result.
struct SkillTool {
    spec: ToolSpec,
    answers: Value,
    calls: Mutex<Vec<String>>,
}

#[async_trait]
impl Tool for SkillTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, _: &ToolContext, args: JsonValue) -> ToolOutcome {
        let name = args["name"].as_str().unwrap().to_owned();
        self.calls.lock().unwrap().push(name.clone());
        let fallback = json!(format!("Loaded skill: {name}"));
        match self.answers.get(&name).unwrap_or(&fallback) {
            Value::String(text) if text.starts_with("Error: ") => Err(ToolError::new(ToolErrorCode::Internal { incident_id: String::new() }, text.clone())),
            Value::String(text) => Ok(ToolOutput { parts: vec![ToolPart::Text(text.clone())], ..ToolOutput::default() }),
            envelope => Ok(ToolOutput {
                parts: vec![ToolPart::Text(envelope["result"].as_str().unwrap().to_owned())],
                follow_up_messages: envelope["bodies"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|b| FollowUpMessage { text: b.as_str().unwrap().to_owned(), meta: Some("skill".to_owned()) })
                    .collect(),
                ..ToolOutput::default()
            }),
        }
    }
}

struct Gate {
    deny: Option<String>,
}

#[async_trait]
impl ToolGate for Gate {
    async fn check_call(&self, _: &str, _: &GateCall) -> GateDecision {
        GateDecision::Allow
    }

    fn pre_dispatch_deny(&self, _: &GateCall) -> Option<String> {
        self.deny.clone()
    }
}

fn tool_env() -> ToolEnv {
    let tokens = mixdog_rt::testing::tokens();
    ToolEnv {
        thread_id: ThreadId::from("t"),
        turn_id: TurnId::from("r"),
        cwd: mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir()).unwrap(),
        surface: SurfaceKind::Lead,
        io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
        approvals: Arc::new(MockApprovalGate::default()),
        files: Arc::new(MockFileService::default()),
        processes: Arc::new(MockProcessManager::default()),
        progress: Arc::new(MockProgress::default()),
        deadline_of: None,
        notify: None,
        review: None,
        background: None,
    }
}

fn content_of(prompt: &Value) -> Content {
    match prompt {
        Value::String(text) => Content::Text(text.clone().into()),
        Value::Array(parts) => Content::Parts(parts.iter().map(|p| ContentPart::Text(p["text"].as_str().unwrap().to_owned(), None)).collect()),
        other => panic!("{other}"),
    }
}

/// A transcript message as the golden writes it: its text and its `meta`.
fn shown(message: &AgentMessage) -> (String, Value) {
    let Content::Text(text) = &message.message.content else { panic!("text expected") };
    let meta = match message.source {
        Some(Source::SkillContext) => json!({"source": "skill-context"}),
        Some(Source::Skill) => json!("skill"),
        other => panic!("source {other:?}"),
    };
    (text.to_string(), meta)
}

fn named_tool(name: &str, aliases: &[&str]) -> Arc<dyn Tool> {
    Arc::new(SkillTool {
        spec: ToolSpec {
            name: name.to_owned(),
            title: None,
            trigger: None,
            public: true,
            aliases: aliases.iter().map(|a| (*a).to_owned()).collect(),
            description: String::new(),
            input_schema: json!({"type": "object"}),
            annotations: ToolAnnotations::default(),
            parallel_safe: true,
            exclusive_with: Vec::new(),
        },
        answers: json!({}),
        calls: Mutex::new(Vec::new()),
    })
}

fn empty_hub() -> Arc<McpHub> {
    let tokens = mixdog_rt::testing::tokens();
    McpHub::new(
        McpIo { spawn: tokens.spawn_io, durability: tokens.durability_io, cpu: tokens.cpu_bulk },
        std::env::temp_dir().join("mcp-seams-artifacts"),
        OutputPolicy::default(),
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn the_resolver_finds_pool_tools_by_name_or_alias_and_nothing_else_without_a_server() {
    let resolver = McpAwareResolver::new(vec![named_tool("read", &["Read"]), named_tool("grep", &[])], empty_hub());
    let name = |found: Option<Arc<dyn Tool>>| found.map(|tool| tool.spec().name.clone());
    assert_eq!(name(resolver.resolve(None, "read")).as_deref(), Some("read"));
    assert_eq!(name(resolver.resolve(None, "Read")).as_deref(), Some("read"));
    assert_eq!(name(resolver.resolve(None, "grep")).as_deref(), Some("grep"));
    assert!(resolver.resolve(None, "edit").is_none());
    // An MCP tool of a server the hub does not run resolves to nothing (so the call is not outbound).
    assert!(resolver.resolve(None, "mcp__mail__send").is_none());
}

struct Runs(Option<GateRun>);
#[async_trait]
impl UnattendedRuns for Runs {
    async fn run_of(&self, thread: &ThreadId) -> Option<GateRun> {
        (thread.as_str() == "sess_task").then(|| self.0.clone()).flatten()
    }
}

struct Contacts;
#[async_trait::async_trait]
impl ContactBots for Contacts {
    async fn is_contact_bot(&self, agent_id: &str) -> bool {
        agent_id == "ann"
    }
}

struct AllowAll(bool);
impl AllowAllActions for AllowAll {
    fn allow_all_actions(&self) -> bool {
        self.0
    }
}

/// The gate's connector account is the hub's choice among the connector's accounts (`resolveMcpToolAccount`).
#[tokio::test(flavor = "multi_thread")]
async fn the_gate_env_binds_a_connector_call_to_the_hubs_account_choice() {
    use mixdog_mcp::McpServerConfig;
    use mixdog_mcp::connector_accounts::AccountHealth;
    use mixdog_mcp::connector_accounts::AccountReport;
    use mixdog_mcp::connector_accounts::AccountSeed;
    use mixdog_mcp::connector_accounts::ConnectorAccounts;

    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let hub = empty_hub();
    // The server never starts (no such program), but it is known: a call resolves to it.
    let missing = dir.path().join("no-such-program");
    hub.apply(vec![McpServerConfig::from_entry("linear", &json!({"command": missing.to_string_lossy()}), &std::env::vars().collect()).unwrap()]);
    let seeds = [("linear", "a@example.com"), ("linear-2", "b@example.com")]
        .map(|(name, email)| AccountSeed { name: name.to_owned(), id: format!("{name}|{email}"), email: email.to_owned() })
        .to_vec();
    let accounts = ConnectorAccounts::new("linear", seeds, Arc::new(AccountHealth::default()), dir.path().to_path_buf(), tokens.maintenance_io).unwrap();
    for name in ["linear", "linear-2"] {
        accounts.note_tools(name, vec!["search".to_owned()]);
        accounts.record(name, &AccountReport::default());
    }
    accounts.set_listed(vec!["search".to_owned()]);
    hub.set_connector_accounts("linear", accounts);

    let run = GateRun { kind: RunKind::Schedule, agent_id: "ann".to_owned() };
    let env = HostGateEnv::new(Arc::new(Runs(Some(run))), Arc::new(Contacts), Arc::new(AllowAll(true)), hub);
    let header = Header::new();
    let bound = |args: Value| {
        let call = GateCall::new("mcp__linear__search", args);
        let (env, header) = (&env, &header);
        async move { env.connector_account(&ThreadId::from("sess_a"), header, &call).await }
    };
    // The account the call names; without one, the connector's default.
    let named = bound(json!({"account": "linear-2"})).await.unwrap().unwrap();
    assert_eq!((named.name.as_str(), named.label.as_str()), ("linear-2", "b@example.com"));
    let default = bound(json!({})).await.unwrap().unwrap();
    assert_eq!((default.name.as_str(), default.label.as_str()), ("linear", "a@example.com"));
    // An account that does not exist is the refusal, with the usable ones listed.
    let refusal = bound(json!({"account": "nobody"})).await.unwrap_err();
    assert_eq!(refusal, "No connected Linear account is \"nobody\". Usable Linear accounts: a@example.com, b@example.com. Pass one as `account`.");
    // A session of another MCP scope has none of this scope's accounts (`resolveMcpToolAccount` reads its `scopeId`).
    let mut elsewhere = Header::new();
    elsewhere.insert("mcpScopeId".to_owned(), json!("agent-runtime-7"));
    let search = GateCall::new("mcp__linear__search", json!({}));
    assert_eq!(env.connector_account(&ThreadId::from("sess_a"), &elsewhere, &search).await, Ok(None));
    // A tool of a server the hub does not know is bound to nothing.
    let other = GateCall::new("mcp__other__search", json!({}));
    assert_eq!(env.connector_account(&ThreadId::from("sess_a"), &header, &other).await, Ok(None));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_gate_env_takes_the_run_the_contact_bots_and_allow_all_from_their_owners() {
    let run = GateRun { kind: RunKind::Schedule, agent_id: "ann".to_owned() };
    let env = HostGateEnv::new(Arc::new(Runs(Some(run.clone()))), Arc::new(Contacts), Arc::new(AllowAll(true)), empty_hub());
    assert_eq!(env.run_of(&ThreadId::from("sess_task")).await, Some(run));
    assert_eq!(env.run_of(&ThreadId::from("sess_a")).await, None);
    assert!(env.is_contact_bot("ann").await && !env.is_contact_bot("bob").await);
    assert!(env.allow_all_actions());
}

/// "Allow all actions" is on only when the stored option is `true` (`developerOptionEnabledStrict`).
/// Writes `body` to `path` (parent directories made) as a durability-lane job.
async fn write_file(path: &Path, body: &[u8]) {
    use mixdog_rt::LaneToken;
    let (path, body) = (path.to_owned(), body.to_vec());
    mixdog_rt::testing::tokens()
        .durability_io
        .submit(&tokio_util::sync::CancellationToken::new(), move |lane| mixdog_statefile::write_file(lane, &path, &body, &mixdog_statefile::Opts::default()))
        .unwrap()
        .await
        .unwrap()
        .unwrap();
}

/// `std::fs::remove_dir_all(path).unwrap()` as a durability-lane job.
async fn remove_dir_all(path: &Path) {
    use mixdog_rt::LaneToken;
    let path = path.to_owned();
    mixdog_rt::testing::tokens()
        .durability_io
        .submit(&tokio_util::sync::CancellationToken::new(), move |lane| mixdog_statefile::remove_dir_all(lane, &path))
        .unwrap()
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn allow_all_actions_is_on_only_for_a_stored_true() {
    use mixdog_core_api::mock::MockStatePublisher;
    use mixdog_core_config::config::Config;
    use mixdog_core_config::config::ConfigLanes;

    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    for (index, (stored, expected)) in [
        (json!({"agent": {"developer": {"allowAllActions": true}}}), true),
        (json!({"agent": {"developer": {"allowAllActions": "true"}}}), false),
        (json!({"agent": {"developer": {"allowAllActions": false}}}), false),
        (json!({"agent": {"developer": {}}}), false),
        (json!({"agent": {}}), false),
    ]
    .into_iter()
    .enumerate()
    {
        let path = dir.path().join(format!("config-{index}.json"));
        write_file(&path, &serde_json::to_vec(&stored).unwrap()).await;
        let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
        let (config, _) = Config::open(path, Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
        assert_eq!(ConfigAllowAll(config).allow_all_actions(), expected, "{stored}");
    }
}

/// `developerOptionEnabledStrict`: the answer is the file's, not the document the core loaded. A file deleted or damaged after
/// the open, and an edit not reloaded yet, are off; the loaded document still says on.
#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::disallowed_methods, reason = "test setup: removes the file the gate reads")]
async fn allow_all_actions_fails_closed_on_what_the_file_holds_now() {
    use mixdog_core_api::mock::MockStatePublisher;
    use mixdog_core_config::config::Config;
    use mixdog_core_config::config::ConfigLanes;

    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mixdog-config.json");
    let on = serde_json::to_vec(&json!({"agent": {"developer": {"allowAllActions": true}}})).unwrap();
    write_file(&path, &on).await;
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let (config, _) = Config::open(path.clone(), Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    let gate = ConfigAllowAll(config.clone());
    assert!(gate.allow_all_actions());
    assert!(config.agent()["developer"]["allowAllActions"] == json!(true));
    for (what, bytes) in [
        ("an edit that turned it off", Some(serde_json::to_vec(&json!({"agent": {"developer": {"allowAllActions": false}}})).unwrap())),
        ("a damaged file", Some(b"{\"agent\": {\"developer\": {\"allowAllActions\": tr".to_vec())),
        ("a file that is not an object", Some(b"[]".to_vec())),
        ("a missing file", None),
    ] {
        write_file(&path, &on).await;
        assert!(gate.allow_all_actions(), "{what}: on again");
        match bytes {
            Some(bytes) => write_file(&path, &bytes).await,
            None => std::fs::remove_file(&path).unwrap(),
        }
        assert!(!gate.allow_all_actions(), "{what}");
        assert!(config.agent()["developer"]["allowAllActions"] == json!(true), "{what}: the loaded document is not what the gate reads");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_skill_listing_answers_from_the_catalog() {
    use mixdog_mcp::skill_catalog::SkillSettings;
    use mixdog_mcp::skill_catalog::SkillSettingsSource;
    use mixdog_mcp::skills::SkillRoot;
    use mixdog_mcp::skills::SkillSource;
    use mixdog_mcp::skills_watch::SkillsWatch;

    struct NoSettings;
    impl SkillSettingsSource for NoSettings {
        fn current(&self) -> SkillSettings {
            SkillSettings::default()
        }
    }

    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("skills");
    write_file(&root.join("alpha").join("SKILL.md"), b"---\nname: alpha\ndescription: Use when alpha.\n---\n\nbody\n").await;
    let skill_root = SkillRoot { dir: root, source: SkillSource::Global, plugin: None };
    let catalog = SkillCatalog::new(
        dir.path().to_path_buf(),
        tokens.maintenance_io,
        Arc::new(move |_lane| vec![skill_root.clone()]),
        Arc::new(NoSettings),
        &SkillsWatch::new(),
    );
    let listed = CatalogSkillsListed(Arc::clone(&catalog));
    // A cold start collects before it answers.
    assert_eq!(listed.any_for(dir.path()).await, Ok(true));
    // A skill added since, after invalidation, is listed on the very next read.
    remove_dir_all(&dir.path().join("skills").join("alpha")).await;
    catalog.invalidate();
    assert_eq!(listed.any_for(dir.path()).await, Ok(false));
    write_file(&dir.path().join("skills").join("beta").join("SKILL.md"), b"---\nname: beta\ndescription: Use when beta.\n---\n\nbody\n").await;
    catalog.invalidate();
    assert_eq!(listed.any_for(dir.path()).await, Ok(true));
}

#[tokio::test(flavor = "multi_thread")]
async fn the_post_tool_dispatch_asks_the_bus_with_the_sessions_common_fields() {
    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let bus = HookBus::new(dir.path().to_path_buf(), tokens.maintenance_io, Arc::new(MockProcessManager::default()), None, None, None);
    let asked = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&asked);
    let dispatch = BusPostToolDispatch::new(
        bus,
        Arc::new(move |session: &str| {
            assert_eq!(session, "s1");
            counter.fetch_add(1, Ordering::SeqCst);
            HookCommon::default()
        }),
    );
    let event = PostToolEvent {
        call_id: "c1".to_owned(),
        name: "edit".to_owned(),
        args: json!({"file_path": "a"}),
        cwd: dir.path().to_string_lossy().into_owned(),
        session_id: "s1".to_owned(),
        result: "ok".to_owned(),
    };
    // No hooks are configured: nothing replaces the result and nothing blocks.
    assert_eq!(dispatch.post_tool(&event).await, PostToolAnswer::default());
    dispatch.post_failure(&event).await;
    let decision = dispatch.post_batch("s1", &event.cwd, 2).await.expect("a batch with calls is dispatched");
    assert!(!decision.blocked);
    assert!(dispatch.post_batch("s1", &event.cwd, 0).await.is_none());
    // Every dispatch reads the session's common fields first (an empty batch included).
    assert_eq!(asked.load(Ordering::SeqCst), 4);
}

/// The live settings gates bound to the env are read at every call: a switch flipped between two reads shows in the second,
/// and an env nothing is bound to switches nothing off.
#[test]
fn the_env_reads_the_live_settings_gates_at_each_use() {
    struct Moving(std::sync::Mutex<Vec<String>>);
    impl mixdog_core::run_host::mcp_seams::SettingGates for Moving {
        fn setting_denied(&self) -> Vec<String> {
            self.0.lock().unwrap().clone()
        }
    }
    let env = HostGateEnv::new(Arc::new(Runs(None)), Arc::new(Contacts), Arc::new(AllowAll(false)), empty_hub());
    assert!(env.live_setting_denied().is_empty(), "nothing bound");
    let gates = Arc::new(Moving(std::sync::Mutex::new(Vec::new())));
    assert!(env.bind_feature_gates(gates.clone()));
    assert!(env.live_setting_denied().is_empty());
    gates.0.lock().unwrap().push("git".to_owned());
    assert_eq!(env.live_setting_denied(), ["git"]);
}

/// The skills installed and what the `Skill` tool answers for the ones a test loads.
fn golden() -> Value {
    json!({
        "available": ["a", "alpha", "beta-two", "path", "pptx", "skill-1", "skill-2", "skill-3", "skill-4", "skill-5", "skill-6", "x1", "image", "setup"],
        "answers": {
            "alpha": { "result": "Loaded skill: alpha", "bodies": ["<skill>\n<name>alpha</name>\nBody of alpha\n</skill>"] },
            "pptx": "Loaded built-in skill: pptx",
            "beta-two": "Error: skill \"beta-two\" not found",
            "path": "Error: skill \"path\" is turned off",
            "a": { "result": "Loaded skill: a (already active; instructions unchanged \u{2014} follow them without calling Skill again)", "bodies": [] },
            "x1": { "result": "Loaded skill: x1", "bodies": ["<skill>\n<name>x1</name>\nBody of x1\n</skill>", "second"] },
        },
    })
}
fn selector(golden: &Value, deny: Option<&str>, fail: bool) -> (ExplicitSkillSelector, Arc<SkillTool>) {
    let available = golden["available"].as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_owned()).collect();
    let tool = Arc::new(SkillTool {
        spec: ToolSpec {
            name: "Skill".to_owned(),
            title: None,
            trigger: None,
            public: true,
            aliases: Vec::new(),
            description: String::new(),
            input_schema: json!({"type": "object"}),
            annotations: ToolAnnotations::default(),
            parallel_safe: true,
            exclusive_with: Vec::new(),
        },
        answers: golden["answers"].clone(),
        calls: Mutex::new(Vec::new()),
    });
    let selector = ExplicitSkillSelector::new(
        Arc::new(Names { available, fail }),
        tool.clone(),
        Arc::new(Gate { deny: deny.map(str::to_owned) }),
        tool_env(),
        CancellationToken::new(),
    );
    (selector, tool)
}
#[tokio::test(flavor = "multi_thread")]
async fn explicit_selection_loads_each_mentioned_skill_and_adds_its_result_and_body_to_the_transcript() {
    let golden = golden();
    let skill_context =
        |result: &str| (format!("<system-reminder>\nExplicit skill selection result:\n{result}\n</system-reminder>"), json!({ "source": "skill-context" }));
    let body = |name: &str| (format!("<skill>\n<name>{name}</name>\nBody of {name}\n</skill>"), json!("skill"));
    let second = || ("second".to_owned(), json!("skill"));
    let cases: Vec<(Value, Vec<&str>, Vec<&str>, Vec<(String, Value)>)> = vec![
        (json!("$alpha"), vec!["alpha"], vec!["alpha"], vec![skill_context("Loaded skill: alpha"), body("alpha")]),
        (json!("$pptx"), vec!["pptx"], vec!["pptx"], vec![skill_context("Loaded built-in skill: pptx")]),
        (json!("$beta-two"), vec!["beta-two"], vec![], vec![skill_context("Error: skill \"beta-two\" not found")]),
        (json!("$path"), vec![], vec![], vec![]),
        (json!("nothing selected here"), vec![], vec![], vec![]),
        (json!("$x1"), vec!["x1"], vec!["x1"], vec![skill_context("Loaded skill: x1"), body("x1"), second()]),
        (
            json!("Skill: \"pptx\"\n\nuse $alpha then $pptx"),
            vec!["pptx", "alpha"],
            vec!["pptx", "alpha"],
            vec![skill_context("Loaded built-in skill: pptx"), skill_context("Loaded skill: alpha"), body("alpha")],
        ),
        (
            json!([{ "type": "text", "text": "Skill: \"alpha\"\n\nrun" }, { "type": "text", "text": "$x1" }]),
            vec!["alpha", "x1"],
            vec!["alpha", "x1"],
            vec![skill_context("Loaded skill: alpha"), body("alpha"), skill_context("Loaded skill: x1"), body("x1"), second()],
        ),
    ];
    for (prompt, calls, applied, messages) in cases {
        let label = format!("{prompt}");
        let (selector, tool) = selector(&golden, None, false);
        let mut transcript = Vec::new();
        let got_applied = selector.select(&content_of(&prompt), true, true, &mut transcript).await;
        assert_eq!(*tool.calls.lock().unwrap(), calls, "{label}: skills loaded");
        assert_eq!(got_applied, applied, "{label}: skills applied");
        let got: Vec<(String, Value)> = transcript.iter().map(shown).collect();
        assert_eq!(got, messages, "{label}: transcript");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn no_more_than_five_skills_are_loaded_for_one_prompt() {
    let golden = golden();
    let (selector, tool) = selector(&golden, None, false);
    let mut transcript = Vec::new();
    let applied = selector.select(&Content::Text("$skill-1 $skill-2 $skill-3 $skill-4 $skill-5 $skill-6".to_owned().into()), true, true, &mut transcript).await;
    assert_eq!(applied, ["skill-1", "skill-2", "skill-3", "skill-4", "skill-5"]);
    assert_eq!(tool.calls.lock().unwrap().len(), 5);
}

/// A native tool-search provider's Skill result (`{"nativeToolSearch": ..}`) is a paired call and result carrying the
/// deferred tools, never the raw payload as text, and its summary says the skill loaded (`prepareExplicitSkills`).
#[tokio::test(flavor = "multi_thread")]
async fn a_native_tool_search_skill_result_loads_the_deferred_tools() {
    let mut golden = golden();
    let payload = json!({"nativeToolSearch": {"provider": "openai", "toolReferences": ["mcp__x__y"], "summary": "Loaded skill: alpha"}}).to_string();
    golden["answers"] = json!({ "alpha": payload });
    let (selector, _) = selector(&golden, None, false);
    let mut transcript = Vec::new();
    let applied = selector.select(&Content::Text("$alpha".to_owned().into()), true, true, &mut transcript).await;
    assert_eq!(applied, ["alpha"]);
    assert_eq!(transcript.len(), 2);
    assert_eq!(transcript[0].message.tool_calls[0].name, "Skill");
    let result = &transcript[1];
    assert_eq!(result.message.content, Content::Text("Loaded skill: alpha".to_owned().into()));
    let native = result.message.native_tool_search.as_ref().expect("the payload rides the result");
    assert_eq!(native["toolReferences"], json!(["mcp__x__y"]));
    assert_ne!(transcript[0].message.tool_calls[0].id, "skill-selection-0");

    // Once the history defines those tools, a later selection is the summary as a reminder (`nativeDefinitionsPresent`).
    let applied = selector.select(&Content::Text("$alpha".to_owned().into()), true, true, &mut transcript).await;
    assert_eq!(applied, ["alpha"]);
    assert_eq!(transcript.len(), 3);
    assert_eq!(
        transcript[2].message.content,
        Content::Text(
            ("<system-reminder>
Explicit skill selection result:
Loaded skill: alpha
</system-reminder>"
                .to_owned())
            .into()
        )
    );
}
/// `selection`, when given (even empty), is read instead of the prompt (`prepareExplicitSkills`).
#[tokio::test(flavor = "multi_thread")]
async fn a_trusted_selection_replaces_the_prompt_even_when_empty() {
    let golden = golden();
    let (selector, tool) = selector(&golden, None, false);
    let selector = selector.with_selection(Some("$alpha".to_owned()));
    let mut transcript = Vec::new();
    selector.select(&Content::Text("no mention here".to_owned().into()), true, true, &mut transcript).await;
    assert_eq!(*tool.calls.lock().unwrap(), ["alpha"]);

    let (selector, tool) = self::selector(&golden, None, false);
    let selector = selector.with_selection(Some(String::new()));
    let mut transcript = Vec::new();
    selector.select(&Content::Text("$alpha".to_owned().into()), true, true, &mut transcript).await;
    assert!(transcript.is_empty() && tool.calls.lock().unwrap().is_empty());
}
#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_cannot_call_skill_selects_nothing() {
    let golden = golden();
    let (selector, tool) = selector(&golden, Some("Skill is not available here"), false);
    let mut transcript = Vec::new();
    selector.select(&Content::Text("$alpha".to_owned().into()), false, true, &mut transcript).await;
    assert!(transcript.is_empty() && tool.calls.lock().unwrap().is_empty());
}
#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_catalog_selects_nothing() {
    let golden = golden();
    let (selector, tool) = selector(&golden, None, true);
    let mut transcript = Vec::new();
    selector.select(&Content::Text("$alpha".to_owned().into()), false, true, &mut transcript).await;
    assert!(transcript.is_empty() && tool.calls.lock().unwrap().is_empty());
}
/// `appendSkillUpdateNotices` (`skill-update-notice.mjs`) over the real skill catalog: a turn's selector compares the body
/// the transcript holds with what the Skill tool would deliver at the folder now, and tells each change of state once: the
/// file edited, the skill removed, the skill back unchanged.
#[tokio::test(flavor = "multi_thread")]
async fn a_loaded_skills_changes_are_announced_from_the_catalog() {
    use mixdog_core::run_host::mcp_seams::SkillDeliveries;
    use mixdog_mcp::skill_catalog::SkillSettings;
    use mixdog_mcp::skill_catalog::SkillSettingsSource;
    use mixdog_mcp::skills::SkillRoot;
    use mixdog_mcp::skills::SkillSource;
    use mixdog_mcp::skills_watch::SkillsWatch;

    struct NoSettings;
    impl SkillSettingsSource for NoSettings {
        fn current(&self) -> SkillSettings {
            SkillSettings::default()
        }
    }

    const V1: &[u8] = b"---\nname: alpha\ndescription: Use when alpha.\n---\n\nbody one\n";
    const V2: &[u8] = b"---\nname: alpha\ndescription: Use when alpha.\n---\n\nbody two\n";
    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("skills").join("alpha").join("SKILL.md");
    write_file(&file, V1).await;
    let skill_root = SkillRoot { dir: dir.path().join("skills"), source: SkillSource::Global, plugin: None };
    let catalog = SkillCatalog::new(
        dir.path().to_path_buf(),
        tokens.maintenance_io,
        Arc::new(move |_lane| vec![skill_root.clone()]),
        Arc::new(NoSettings),
        &SkillsWatch::new(),
    );
    let env = tool_env();
    let cwd = env.cwd.as_path().to_path_buf();
    let (selector, _tool) = selector(&golden(), None, false);
    let selector = selector.with_deliveries(Some(catalog.clone() as Arc<dyn SkillDeliveries>));

    // The body the Skill tool delivered when the skill was loaded.
    let loaded = catalog.delivery("alpha", &cwd).await.expect("the catalog reads").expect("alpha loads");
    assert!(loaded.starts_with("<skill>\n<name>alpha</name>\n") && loaded.contains("body one"), "{loaded}");
    let mut transcript = vec![AgentMessage::user("hi"), AgentMessage::sourced(Source::Skill, loaded)];
    async fn told_in(selector: &ExplicitSkillSelector, transcript: &mut Vec<AgentMessage>) -> Vec<Value> {
        let notices = selector.update_notices(transcript).await;
        let rows: Vec<Value> = notices.iter().map(mixdog_agent::message_row::row_of).collect();
        transcript.extend(notices);
        rows
    }
    assert!(told_in(&selector, &mut transcript).await.is_empty(), "the loaded body is current");

    write_file(&file, V2).await;
    catalog.invalidate();
    let told = told_in(&selector, &mut transcript).await;
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(
        told[0]["content"],
        json!("[mixdog-runtime] Skill \"alpha\" was updated since it was loaded. Reload it with the Skill tool before relying on it.")
    );
    assert_eq!(told[0]["meta"]["source"], json!("skill-update-notice"));
    assert_eq!(told[0]["meta"]["skill"], json!("alpha"));
    assert_eq!(told[0]["meta"]["version"].as_str().map(str::len), Some(16), "{told:?}");
    assert!(told_in(&selector, &mut transcript).await.is_empty(), "told once");

    remove_dir_all(&dir.path().join("skills").join("alpha")).await;
    catalog.invalidate();
    let told = told_in(&selector, &mut transcript).await;
    assert_eq!(
        told,
        [json!({
            "role": "user",
            "content": "[mixdog-runtime] Skill \"alpha\" is no longer available in this session (switched off, removed, or outside this project's scope). Do not rely on its instructions.",
            "meta": { "source": "skill-update-notice", "synthetic": true, "skill": "alpha", "version": "unavailable" },
        })]
    );
    assert!(told_in(&selector, &mut transcript).await.is_empty(), "told once");

    write_file(&file, V1).await;
    catalog.invalidate();
    let told = told_in(&selector, &mut transcript).await;
    assert_eq!(
        told,
        [json!({
            "role": "user",
            "content": "[mixdog-runtime] Skill \"alpha\" is available again, unchanged; its loaded instructions apply again.",
            "meta": { "source": "skill-update-notice", "synthetic": true, "skill": "alpha", "version": "current" },
        })]
    );
    assert!(told_in(&selector, &mut transcript).await.is_empty());
}

/// A skill whose SKILL.md sets `disable-model-invocation: true` is missing from the model's skill list, its name and text with
/// it; the model's own call and a message the person did not type (another agent's, the runtime's) naming it are refused with
/// the reason, while the user's explicit selection in a message they typed loads it through the real `Skill` tool, after which
/// the model may reload it in that conversation. An unmarked skill is listed as before.
#[tokio::test(flavor = "multi_thread")]
async fn a_user_only_skill_loads_only_on_the_users_explicit_invocation() {
    use mixdog_core::run_host::prompt_rebuild::CatalogPromptSkills;
    use mixdog_core::run_host::prompt_rebuild::PromptSkills;
    use mixdog_core_api::domain::tool::CallOptions;
    use mixdog_mcp::skill_catalog::SkillSettings;
    use mixdog_mcp::skill_catalog::SkillSettingsSource;
    use mixdog_mcp::skill_deps::SkillToolDependencies;
    use mixdog_mcp::skill_port::CatalogSkillPort;
    use mixdog_mcp::skill_port::DeferredToolArm;
    use mixdog_mcp::skill_port::TranscriptTexts;
    use mixdog_mcp::skill_port::UserInvocations;
    use mixdog_mcp::skills::SkillRoot;
    use mixdog_mcp::skills::SkillSource;
    use mixdog_mcp::skills_watch::SkillsWatch;
    use mixdog_tools::orch::skill::ArmNotice;
    use mixdog_tools::orch::util::PortError;

    struct NoSettings;
    impl SkillSettingsSource for NoSettings {
        fn current(&self) -> SkillSettings {
            SkillSettings::default()
        }
    }
    struct NoArm;
    #[async_trait]
    impl DeferredToolArm for NoArm {
        async fn arm(&self, _: &ThreadId, _: &SkillToolDependencies) -> Result<ArmNotice, PortError> {
            Ok(ArmNotice::default())
        }
    }
    struct NoTranscript;
    #[async_trait]
    impl TranscriptTexts for NoTranscript {
        async fn user_texts(&self, _: &ThreadId) -> Result<Vec<String>, PortError> {
            Ok(Vec::new())
        }
    }
    #[derive(Default)]
    struct Invoked(std::sync::Mutex<Vec<String>>);
    #[async_trait]
    impl UserInvocations for Invoked {
        async fn invoked(&self, _: &ThreadId) -> Result<Vec<String>, PortError> {
            Ok(self.0.lock().unwrap().clone())
        }
        async fn record(&self, _: &ThreadId, name: &str, _: &mixdog_protocol::TurnId) -> Result<(), PortError> {
            self.0.lock().unwrap().push(name.to_owned());
            Ok(())
        }
    }

    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let skills = dir.path().join("skills");
    write_file(
        &skills.join("deploy").join("SKILL.md"),
        b"---\nname: deploy\ndescription: Ships the release.\ndisable-model-invocation: true\n---\n\nShip it.\n",
    )
    .await;
    write_file(&skills.join("lint").join("SKILL.md"), b"---\nname: lint\ndescription: Checks the style.\n---\n\nLint it.\n").await;
    let skill_root = SkillRoot { dir: skills, source: SkillSource::Global, plugin: None };
    let catalog = SkillCatalog::new(
        dir.path().to_path_buf(),
        tokens.maintenance_io,
        Arc::new(move |_lane| vec![skill_root.clone()]),
        Arc::new(NoSettings),
        &SkillsWatch::new(),
    );
    let env = tool_env();
    let manifest = CatalogPromptSkills(catalog.clone()).manifest(&env.cwd.as_path().to_string_lossy()).await.unwrap();
    assert!(manifest.contains("- lint: Checks the style.") && !manifest.contains("deploy") && !manifest.contains("Ships the release"), "{manifest}");

    let port = Arc::new(CatalogSkillPort::new(catalog.clone(), Arc::new(NoArm), Arc::new(NoTranscript), Arc::new(Invoked::default())));
    let tool: Arc<dyn Tool> = Arc::new(mixdog_tools::orch::skill::SkillTool::new(port));
    let selector = ExplicitSkillSelector::new(catalog.clone(), tool.clone(), Arc::new(Gate { deny: None }), tool_env(), CancellationToken::new());
    let refusal = "Error: skill \"deploy\" runs only when the user invokes it";
    let model_call = ToolContext {
        call_id: mixdog_protocol::ToolCallId::from("c1"),
        thread_id: env.thread_id.clone(),
        turn_id: env.turn_id.clone(),
        tool: "Skill".to_owned(),
        cwd: env.cwd.clone(),
        surface: env.surface,
        cancel: CancellationToken::new(),
        deadline: None,
        progress: env.progress.clone(),
        io: env.io,
        approvals: env.approvals.clone(),
        files: env.files.clone(),
        processes: env.processes.clone(),
        options: CallOptions::default(),
        review: None,
    };
    assert_eq!(tool.call(&model_call, json!({"name": "deploy"})).await.expect_err("refused").message_for_model, refusal);
    assert!(tool.call(&model_call, json!({"name": "lint"})).await.is_ok(), "an unmarked skill loads for the model");

    let mut transcript = Vec::new();
    assert!(selector.select(&Content::Text("use $deploy".to_owned().into()), true, false, &mut transcript).await.is_empty());
    assert!(transcript.iter().any(|message| message.text().contains(refusal)), "a message the person did not type does not invoke it");

    let mut transcript = Vec::new();
    let applied = selector.select(&Content::Text("Skill: \"deploy\"\n\nship it".to_owned().into()), true, true, &mut transcript).await;
    assert_eq!(applied, ["deploy"]);
    assert!(transcript.iter().any(|message| message.text().contains("<name>deploy</name>") && message.text().contains("Ship it.")), "the body joins the turn");
    assert!(tool.call(&model_call, json!({"name": "deploy"})).await.is_ok(), "the model reloads what the user invoked in this conversation");
}
