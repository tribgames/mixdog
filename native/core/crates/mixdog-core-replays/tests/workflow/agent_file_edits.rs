//! An agent whose definition says `noFileEdits`: every session that runs as it (a spawned worker, its bot home chat, its
//! room seat) is denied the pool's file-writing tools, read from the definition each time the gates are read, so an idle
//! session follows a switch moved since its last turn.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_app_protocol::v2::thread::ToolProfile;
use mixdog_core::run_host::fixture_fs;
use mixdog_core::run_host::session_tools::Resolve;
use mixdog_core::run_host::session_tools::resolve;
use mixdog_core::run_host::tool_availability::stage_tool_availability;
use mixdog_core::run_host::tool_availability::stage_tool_availability_with_harness;
use mixdog_core::run_host::workflow_surface::FeatureFacts;
use mixdog_core::run_host::workflow_surface::FeatureProbes;
use mixdog_core::run_host::workflow_surface::RunWorkflowSurface;
use mixdog_core::run_host::workflow_surface::SurfaceParts;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolAnnotations;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolOutput;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_core_base::rooms::ids::agent_home_session_id;
use mixdog_core_base::rooms::ids::room_member_session_id;
use mixdog_core_config::workflow::WorkflowPaths;
use mixdog_core_session::session::session_options::write_header;
use mixdog_core_session::session::thread_switches::SurfaceFailure;
use mixdog_store::schema::record::Header;
use mixdog_tools::fs::ApplyPatchTool;
use mixdog_tools::fs::EditTool;
use mixdog_tools::fs::WriteTool;
use mixdog_tools::policy::SessionSurface;
use mixdog_tools::policy::surface::SessionClass;
use mixdog_tools::policy::surface::file_write_tool_names;
use serde_json::Value;
use serde_json::json;

use super::testing::World;
use super::testing::open_world;

struct Facts;

#[async_trait]
impl FeatureProbes for Facts {
    async fn read(&self) -> Result<FeatureFacts, SurfaceFailure> {
        Ok(FeatureFacts::default())
    }
}

struct Stub(ToolSpec);

#[async_trait]
impl Tool for Stub {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, _: &ToolContext, _: Value) -> ToolOutcome {
        Ok(ToolOutput::default())
    }
}

fn stub(name: &str) -> Arc<dyn Tool> {
    Arc::new(Stub(ToolSpec {
        name: name.into(),
        title: None,
        trigger: None,
        public: true,
        aliases: Vec::new(),
        description: String::new(),
        input_schema: json!({}),
        annotations: ToolAnnotations::default(),
        parallel_safe: true,
        exclusive_with: Vec::new(),
    }))
}

/// The file tools as registered, and stand-ins for the tools a reviewer keeps.
fn pool() -> Vec<Arc<dyn Tool>> {
    let edit: Arc<dyn Tool> = Arc::new(EditTool::new());
    let patch: Arc<dyn Tool> = Arc::new(ApplyPatchTool::new());
    let write: Arc<dyn Tool> = Arc::new(WriteTool::new());
    vec![stub("read"), edit, stub("shell"), stub("grep"), patch, write]
}

const CHECKER_ON: &str = r#"{"name":"Checker","noFileEdits":true}"#;
const CHECKER_OFF: &str = r#"{"name":"Checker"}"#;

async fn world() -> World {
    let data = json!({
        "agents/checker/AGENT.md": "---\nname: Checker\n---\nCheck the work.",
        "agents/checker/agent.json": CHECKER_ON,
    });
    open_world(&json!({}), &data, &json!({})).await
}

fn surface(world: &World) -> RunWorkflowSurface {
    RunWorkflowSurface::new(SurfaceParts {
        lane: mixdog_rt::testing::tokens().interactive_io,
        paths: WorkflowPaths { root: world.root.clone(), data: world.data.clone() },
        config: world.config.clone(),
        agents: world.agents.clone(),
        probes: Arc::new(Facts),
        env: Arc::new(|_| None),
        tool_profile: ToolProfile::Interactive,
        standalone: Vec::new(),
        agent_tools: Vec::new(),
        file_write_tools: file_write_tool_names(&pool()),
    })
}

/// A home or room seat header as `DirectorySessions::create` writes it: a Lead's session options, run as `agent`.
fn seat(id: &str, agent: &str) -> Header {
    let mut header = Header::new();
    header.insert("id".into(), json!(id));
    write_header(&Default::default(), &mut header);
    header.insert("agent".into(), json!(agent));
    header
}

fn names(list: &[Arc<dyn Tool>]) -> Vec<String> {
    list.iter().map(|tool| tool.spec().name.clone()).collect()
}

/// The tools a session seeded from `header` resolves to with `denied` as its gates (the seed's own resolution).
fn seeded(header: &Header, denied: &[String], agent_owned: bool) -> Vec<String> {
    let mut disallowed: Vec<String> =
        header.get("disallowedTools").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    disallowed.extend(denied.iter().cloned());
    let request = Resolve {
        tool_spec: header.get("toolSpec"),
        model: "claude-opus-4-6",
        skills_listed: false,
        agent_owned,
        schema_allowed: None,
        disallowed: &disallowed,
    };
    names(&resolve(&pool(), Vec::new(), &request))
}

#[test]
fn the_file_writing_tools_are_the_ones_marked_as_writing_files() {
    assert_eq!(file_write_tool_names(&pool()), ["edit", "apply_patch", "write"]);
}

/// A worker, a bot home chat and a room seat of the agent are all seeded without a file-writing tool and keep the rest;
/// an agent that says nothing keeps them.
#[tokio::test]
async fn every_session_run_as_a_no_file_edits_agent_is_seeded_without_file_writing_tools() {
    let world = world().await;
    let surface = surface(&world);
    let worker: Header = json!({ "agent": "checker", "owner": "agent", "toolSpec": "full" }).as_object().cloned().unwrap();
    let home = seat(&agent_home_session_id("checker").unwrap(), "checker");
    let room = seat(&room_member_session_id("standup1", "checker").unwrap(), "checker");
    for (header, agent_owned) in [(&worker, true), (&home, false), (&room, false)] {
        let denied = surface.feature_denied(Some(header)).await.unwrap();
        for tool in ["edit", "apply_patch", "write"] {
            assert!(denied.iter().any(|name| name == tool), "{tool} not denied to {header:?}");
        }
        let tools = seeded(header, &denied, agent_owned);
        assert!(!tools.iter().any(|name| name == "edit" || name == "apply_patch"), "{tools:?}");
        assert!(["read", "shell", "grep"].iter().all(|kept| tools.iter().any(|name| name == kept)), "{tools:?}");
    }
    let other = seat(&agent_home_session_id("other").unwrap(), "other");
    let denied = surface.feature_denied(Some(&other)).await.unwrap();
    assert!(!denied.iter().any(|name| name == "edit" || name == "apply_patch" || name == "write"), "{denied:?}");
    assert!(seeded(&other, &denied, false).contains(&"edit".to_owned()));
}

/// `harness.json` `classDisabledTools`: each session reads the list of its class (a `noFileEdits` worker the read-only
/// agent's, another worker the agent's, a home chat the bot's), and a class with no list of its own (a coding Lead) keeps
/// `disabledTools`. A bot chat staged with its list refuses only what that list names.
#[tokio::test]
async fn each_session_class_follows_its_own_harness_list() {
    let world = world().await;
    let surface = surface(&world);
    fixture_fs::write(
        &world.data.join("harness.json"),
        r#"{"disabledTools":["grep"],"classDisabledTools":{"agent":["shell"],"bot":["read"],"readonlyAgent":[]}}"#,
    );
    let checker: Header = json!({ "agent": "checker", "owner": "agent", "toolSpec": "full" }).as_object().cloned().unwrap();
    let worker: Header = json!({ "agent": "other", "owner": "agent", "toolSpec": "full" }).as_object().cloned().unwrap();
    let home = seat(&agent_home_session_id("checker").unwrap(), "checker");
    let lead: Header = json!({ "sessionMode": "coding" }).as_object().cloned().unwrap();
    for (header, class, list) in [
        (&checker, SessionClass::ReadOnlyAgent, &[][..]),
        (&worker, SessionClass::Agent, &["shell"][..]),
        (&home, SessionClass::Bot, &["read"][..]),
        (&lead, SessionClass::Lead, &["grep"][..]),
    ] {
        let (_, harness, got) = surface.feature_denied_parts(Some(header)).await.unwrap();
        assert_eq!(got, class, "{header:?}");
        assert_eq!(harness, list, "{class:?}");
    }
    let (_, harness, class) = surface.feature_denied_parts(None).await.unwrap();
    assert_eq!((class, harness), (SessionClass::Lead, vec!["grep".to_owned()]), "no session is a Lead");

    let mut bot = home.clone();
    bot.insert("tools".into(), json!([{ "name": "read" }, { "name": "grep" }, { "name": "shell" }]));
    bot.insert("callerDisallowedTools".into(), json!([]));
    let (feature_only, harness, _) = surface.feature_denied_parts(Some(&bot)).await.unwrap();
    stage_tool_availability_with_harness(&mut bot, &feature_only, &file_write_tool_names(&pool()), &harness, &[], 1);
    let gate = SessionSurface::from_header(&bot, Vec::new());
    assert!(gate.refusal("read", None).is_some(), "the bot list closes read");
    assert!(gate.refusal("grep", None).is_none() && gate.refusal("shell", None).is_none(), "other classes' lists do not apply");
}

/// An idle worker's next turn start follows the switch both ways: turned on, its file tools are denied (and a call is
/// refused); turned off, they are open again.
#[tokio::test]
async fn an_idle_session_follows_the_switch_at_its_next_turn_both_ways() {
    let world = world().await;
    let surface = surface(&world);
    let file_write = file_write_tool_names(&pool());
    let mut header: Header = json!({
        "agent": "checker",
        "owner": "agent",
        "tools": [{ "name": "read" }, { "name": "edit" }, { "name": "shell" }],
        "disallowedTools": [],
        "callerDisallowedTools": [],
    })
    .as_object()
    .cloned()
    .unwrap();
    let manifest = world.data.join("agents/checker/agent.json");

    let denied = surface.feature_denied(Some(&header)).await.unwrap();
    let moved = stage_tool_availability(&mut header, &denied, &file_write, &[], 1).expect("the switch closed the file tools");
    assert_eq!(moved.removed, ["edit"]);
    let gate = SessionSurface::from_header(&header, Vec::new());
    assert!(gate.refusal("edit", None).is_some() && gate.refusal("write", None).is_some());
    assert!(gate.refusal("shell", None).is_none());

    fixture_fs::write(&manifest, CHECKER_OFF);
    let denied = surface.feature_denied(Some(&header)).await.unwrap();
    let moved = stage_tool_availability(&mut header, &denied, &file_write, &[], 2).expect("the switch opened the file tools");
    assert_eq!(moved.added, ["edit"]);
    let gate = SessionSurface::from_header(&header, Vec::new());
    assert!(gate.refusal("edit", None).is_none() && gate.refusal("write", None).is_none());

    fixture_fs::write(&manifest, CHECKER_ON);
    let denied = surface.feature_denied(Some(&header)).await.unwrap();
    assert_eq!(stage_tool_availability(&mut header, &denied, &file_write, &[], 3).expect("closed again").removed, ["edit"]);
}
