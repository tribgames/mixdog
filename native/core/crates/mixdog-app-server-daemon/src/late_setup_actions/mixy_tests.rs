//! Mixy's instructions have one writer and one revision: `read_definition`/`save_definition` on agent `lead` and
//! `read_harness_text`/`save_harness_text` on `role`/`mixy` both go through the instructions service, so a revision read
//! on one route is the one the other saves against.

#![allow(clippy::disallowed_methods, reason = "test setup: seeds the shipped rule on the test thread")]

use std::sync::Arc;

use mixdog_core_agents::agents::AgentDefinitions;
use mixdog_core_agents::agents::AgentEffects;
use mixdog_core_agents::agents::AgentEvidence;
use mixdog_core_agents::setup::DefinitionSetup;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_config::config::AgentRoutes;
use mixdog_core_config::config::Config;
use mixdog_core_config::tool_modules::ToolModulesError;
use mixdog_core_domains::domains::instructions::HarnessPreview;
use mixdog_core_domains::domains::instructions::HarnessPreviewRequest;
use mixdog_core_domains::domains::instructions::InstructionFilesMode;
use mixdog_core_domains::domains::instructions::InstructionPaths;
use mixdog_core_domains::domains::instructions::InstructionsChanged;
use mixdog_core_domains::domains::instructions::InstructionsService;
use mixdog_core_domains::domains::instructions::setup_actions::HarnessTextSetup;
use mixdog_core_ports::ports::setup_actions::CallerScope;
use mixdog_core_ports::ports::setup_actions::SetupCallers;
use serde_json::json;

use super::*;
use crate::compose_domains::internal_request;

struct Quiet;

#[async_trait]
impl InstructionFilesMode for Quiet {
    async fn set(&self, _: &str) -> Result<Value, ToolModulesError> {
        Ok(json!({}))
    }
    async fn current(&self) -> Value {
        json!({})
    }
}

#[async_trait]
impl InstructionsChanged for Quiet {
    async fn changed(&self) {}
}

#[async_trait]
impl HarnessPreview for Quiet {
    async fn preview(&self, _: HarnessPreviewRequest) -> Result<Value, String> {
        Ok(json!({}))
    }
}

#[async_trait]
impl AgentEvidence for Quiet {
    async fn home_greeted(&self, _: &str) -> bool {
        false
    }
    async fn home_chatted(&self, _: &str) -> Result<bool, String> {
        Ok(false)
    }
    async fn mixy_owns_routines(&self) -> Result<bool, String> {
        Ok(false)
    }
}

#[async_trait]
impl AgentEffects for Quiet {
    async fn agents_changed(&self) {}
    async fn reload_routines(&self) -> Result<(), String> {
        Ok(())
    }
    async fn set_agent_route(&self, _: &str, _: &Value) -> Result<(), String> {
        Ok(())
    }
    async fn delete_owned_routines(&self, _: &str) -> Result<mixdog_core_agents::agents::OwnedRoutines, String> {
        Ok(Default::default())
    }
}

/// The person's own session, as Mixy.
#[async_trait]
impl SetupCallers for Quiet {
    async fn scope(&self, _: &ThreadId) -> CallerScope {
        CallerScope::Human
    }
    async fn is_heartbeat(&self, _: &ThreadId) -> bool {
        false
    }
    async fn acting_agent(&self, _: &ThreadId) -> Result<String, CoreError> {
        Ok("lead".into())
    }
    async fn agent_mode(&self, _: &ThreadId) -> bool {
        true
    }
}

/// The instructions service as the late domain table calls it.
struct Direct(Arc<InstructionsService>);

#[async_trait]
impl InstructionCalls for Direct {
    async fn call(&self, method: &'static str, params: Value) -> Result<Value, CoreError> {
        match self.0.call(internal_request(method, params, "test")).await? {
            Reply::Value(value) => Ok(value),
            Reply::Subscribe(_) => panic!("never subscribes"),
        }
    }
}

async fn run(owner: &dyn SetupActions, args: Value) -> Result<Value, String> {
    let thread = ThreadId::from("sess_mixy");
    match owner.run(&SetupCall { action: args["action"].as_str().unwrap(), args: &args, thread: &thread }).await {
        Ok(value) => Ok(value),
        Err(PortError::Failed { message, .. }) => Err(message),
        Err(other) => panic!("{other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_revision_of_mixys_instructions_read_on_either_route_is_saved_on_the_other() {
    let dir = tempfile::tempdir().unwrap();
    let (shipped, data) = (dir.path().join("package/src"), dir.path().join("data"));
    std::fs::create_dir_all(shipped.join("rules/bot-mode")).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    // Only the shipped text: the case the two revision schemes once told apart.
    std::fs::write(shipped.join("rules/bot-mode/MIXY.md"), "Shipped way.\n").unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let quiet = Arc::new(Quiet);
    let instructions = InstructionsService::new(
        InstructionPaths {
            shipped_orchestration: shipped.join("orchestration"),
            shipped_output_styles: shipped.join("output-styles"),
            shipped_rules: shipped.join("rules"),
            data_dir: data.clone(),
        },
        quiet.clone(),
        quiet.clone(),
        quiet.clone(),
        mixdog_core_base::support::testing::scopes(&data, "instructions").await,
        &tokens,
    );
    let lanes = mixdog_core_config::config::ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let (config, _) = Config::open(data.join("mixdog-config.json"), Arc::new(mixdog_core_api::mock::MockStatePublisher::default()), lanes).await.unwrap();
    let agents = Arc::new(
        AgentDefinitions::new(
            &shipped,
            &data,
            tokens.interactive_io,
            AgentRoutes::new(config, data.clone()),
            quiet.clone(),
            Arc::new(|| Value::Null),
            dir.path().join("tasks"),
        )
        .with_writes(tokens.durability_io, quiet.clone(), Arc::new(String::new)),
    );
    let unused: Arc<dyn DomainService> = Arc::new(mixdog_core_api::mock::MockDomain::serving(&[]));
    let definitions = DefinitionSetup::new(agents, quiet, unused.clone(), unused, instructions.clone());
    let harness = HarnessTextSetup::new(Direct(instructions));
    let read_text = json!({ "action": "read_harness_text", "harnessText": { "group": "role", "id": "mixy" } });
    let read_mixy = json!({ "action": "read_definition", "definitionKind": "agent", "name": "lead" });
    let save_mixy = |body: &str, revision: &Value| json!({ "action": "save_definition", "definitionKind": "agent", "definition": { "id": "lead", "body": body, "expectedRevision": revision } });

    let text = run(&harness, read_text.clone()).await.unwrap();
    let mixy = run(&definitions, read_mixy.clone()).await.unwrap();
    assert_eq!(text["body"].as_str().unwrap().trim(), "Shipped way.");
    assert_eq!((mixy["body"].clone(), mixy["revision"].clone()), (text["body"].clone(), text["revision"].clone()));

    // Read on the harness route, saved on the definition route; then the other way round.
    let saved = run(&definitions, save_mixy("Definition way.", &text["revision"])).await.unwrap();
    let text = run(&harness, read_text.clone()).await.unwrap();
    assert_eq!(text["body"].as_str().unwrap().trim(), "Definition way.");
    assert_eq!(text["revision"], saved["revision"]);
    let save_text = json!({ "action": "save_harness_text", "harnessText": { "group": "role", "id": "mixy", "body": "Harness way.", "expectedRevision": saved["revision"] } });
    let saved_text = run(&harness, save_text).await.unwrap();

    // A revision either route answered before the last save is refused, and nothing changes.
    let stale = run(&definitions, save_mixy("Late.", &saved["revision"])).await.unwrap_err();
    assert!(stale.starts_with("INSTRUCTION_FILE_CONFLICT"), "{stale}");
    let mixy = run(&definitions, read_mixy).await.unwrap();
    assert_eq!(mixy["body"].as_str().unwrap().trim(), "Harness way.");
    assert_eq!(mixy["revision"], saved_text["revision"]);
}
