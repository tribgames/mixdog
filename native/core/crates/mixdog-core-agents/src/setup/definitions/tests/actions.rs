//! The definition actions of the three kinds: what each asks of the agent store, the workflow
//! service and the skills service, and what it answers.

use std::sync::Mutex;

use mixdog_core_api::CoreRequest;
use mixdog_core_api::Reply;
use serde_json::Value;
use serde_json::json;

use super::*;

/// The workflow, skills and instructions services: a canned world, every call logged. Mixy's instructions read at the
/// revision `rev:<text>`.
struct Services {
    workflows: Value,
    skills: Value,
    mixy: Mutex<String>,
    log: Mutex<Vec<(String, Value, Option<String>)>>,
}

impl Services {
    fn mixy_state(&self) -> Value {
        let body = self.mixy.lock().unwrap().clone();
        json!({ "group": "role", "id": "mixy", "body": body, "revision": format!("rev:{body}") })
    }
    fn calls(&self) -> Vec<String> {
        self.log.lock().unwrap().iter().map(|(method, _, _)| method.clone()).collect()
    }
    fn last(&self) -> (String, Value) {
        let (method, params, op) = self.log.lock().unwrap().last().cloned().unwrap();
        assert!(op.is_none(), "expected read call {method} without opId, got {op:?}");
        (method, params)
    }
    fn last_mutation(&self) -> (String, Value) {
        let (method, mut params, op) = self.log.lock().unwrap().last().cloned().unwrap();
        let op = op.unwrap_or_else(|| panic!("expected mutation {method} to carry req.op"));
        let param_op = params.as_object_mut().and_then(|map| map.shift_remove("opId"));
        assert_eq!(param_op, Some(Value::String(op)), "{method} params.opId must match req.op");
        (method, params)
    }
}

fn domain(message: String) -> CoreError {
    CoreError::DomainError { domain: "canned".into(), code: None, message: Some(message.into()), detail: None }
}

#[async_trait]
impl DomainService for Services {
    fn methods(&self) -> &'static [&'static str] {
        &[]
    }

    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let p = req.params.clone();
        self.log.lock().unwrap().push((req.method.as_str().to_owned(), p.clone(), req.op.as_ref().map(|id| id.as_str().to_owned())));
        let text = |key: &str| p[key].as_str().unwrap_or_default().to_owned();
        let value = match req.method.as_str() {
            "config/getWorkflowPack" => {
                let id = text("workflowId");
                self.workflows.get(&id).cloned().ok_or_else(|| domain(format!("workflow \"{id}\" not found")))?
            }
            "config/createWorkflow" | "config/saveWorkflowPack" | "skills/addSkill" | "skills/saveSkill" => json!({ "sent": p }),
            "config/deleteWorkflow" => json!({ "id": p["workflowId"], "deleted": true, "revertedToBuiltIn": false }),
            "skills/skillContent" => {
                let name = text("name");
                let skill = self.skills.get(&name).ok_or_else(|| domain(format!("skill not found: {name}")))?;
                json!({ "content": skill["content"] })
            }
            "skills/skillsStatus" => json!({ "skills": self.skills.as_object().unwrap().values().map(|s| s["row"].clone()).collect::<Vec<_>>() }),
            "instructions/getInstructionFile" => self.mixy_state(),
            "instructions/saveInstructionFile" => {
                let input = &p["input"];
                if input["expectedRevision"] != self.mixy_state()["revision"] {
                    let message = "INSTRUCTION_FILE_CONFLICT: \"mixy\" changed since it was loaded";
                    return Err(CoreError::DomainError {
                        domain: "instructions".into(),
                        code: Some("INSTRUCTION_FILE_CONFLICT".into()),
                        message: Some(message.into()),
                        detail: None,
                    });
                }
                *self.mixy.lock().unwrap() = input["body"].as_str().unwrap().to_owned();
                self.mixy_state()
            }
            other => panic!("{other}"),
        };
        Ok(Reply::Value(value))
    }

    fn notify(&self, _: mixdog_core_api::ids::Method, _: Value, _: mixdog_core_api::ids::ConnectionId) -> mixdog_core_api::service::Admit {
        unreachable!("no notifications")
    }
}

fn world_services() -> Arc<Services> {
    Arc::new(Services {
        workflows: json!({
            "mine": { "id": "mine", "originalName": "x", "name": "mine", "description": "d", "body": "old", "extra": 1 },
        }),
        skills: json!({
            "tidy": { "content": "Tidy body", "row": { "name": "tidy", "description": "Cleans", "whenToUse": "after edits", "toolDependencies": ["shell"], "editable": false } },
            "mine": { "content": "Mine body", "row": { "name": "mine", "description": "Mine d", "whenToUse": "w", "toolDependencies": ["shell"], "editable": true } },
        }),
        mixy: Mutex::new("Shipped way.".into()),
        log: Mutex::default(),
    })
}

struct Rig {
    _dir: tempfile::TempDir,
    setup: DefinitionSetup,
    agents: Arc<AgentDefinitions>,
    services: Arc<Services>,
}

async fn rig() -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let (config, _) = Config::open(dir.path().join("mixdog-config.json"), Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    let agents = Arc::new(
        AgentDefinitions::new(
            dir.path().join("shipped"),
            dir.path().join("data"),
            tokens.interactive_io,
            AgentRoutes::new(config, dir.path().join("data")),
            Arc::new(NoEvidence),
            Arc::new(|| Value::Null),
            dir.path().join("task"),
        )
        .with_writes(tokens.durability_io, Arc::new(NoEffects::default()), Arc::new(String::new)),
    );
    let services = world_services();
    let setup = DefinitionSetup::new(agents.clone(), Arc::new(Callers), services.clone(), services.clone(), services.clone());
    Rig { _dir: dir, setup, agents, services }
}

/// The answer of `args` as run from chat `thread`: the result, or the refusal's text.
async fn act(rig: &Rig, thread: &str, args: Value) -> Result<Value, String> {
    let thread = ThreadId::from(thread);
    let call = SetupCall { action: args["action"].as_str().unwrap(), args: &args, thread: &thread };
    match rig.setup.run(&call).await {
        Ok(value) => Ok(value),
        Err(PortError::Failed { message, .. } | PortError::Denied(message)) => Err(message),
        Err(other) => panic!("{other:?}"),
    }
}

const TASK: &str = "sess_task_1";
const MIXY: &str = "sess_mixy";

fn agent(action: &str, definition: Value) -> Value {
    json!({ "action": action, "definitionKind": "agent", "definition": definition })
}

#[tokio::test]
async fn an_agent_cannot_be_created_under_an_id_that_is_taken_including_a_built_in_service() {
    let rig = rig().await;
    act(&rig, TASK, agent("create_definition", json!({ "id": "scout", "body": "b" }))).await.unwrap();
    for id in ["scout", "maintainer"] {
        let error = act(&rig, TASK, agent("create_definition", json!({ "id": id, "body": "b" }))).await.unwrap_err();
        assert_eq!(error, format!("agent \"{id}\" already exists"));
    }
}

#[tokio::test]
async fn saving_an_agent_keeps_what_the_edit_does_not_name_and_cannot_change_its_kind() {
    let rig = rig().await;
    act(&rig, MIXY, agent("create_definition", json!({ "name": "Scout", "description": "Finds things", "body": "Look around" }))).await.unwrap();

    let edited = act(&rig, TASK, agent("save_definition", json!({ "id": "scout", "body": "Look harder" }))).await.unwrap();
    assert_eq!(
        (edited["body"].clone(), edited["name"].clone(), edited["description"].clone(), edited["kind"].clone()),
        (json!("Look harder"), json!("Scout"), json!("Finds things"), json!("bot"))
    );
    let described = act(&rig, TASK, agent("save_definition", json!({ "id": "scout", "description": "Finds more" }))).await.unwrap();
    assert_eq!((described["body"].clone(), described["description"].clone()), (json!("Look harder"), json!("Finds more")));

    let kind = act(&rig, TASK, agent("save_definition", json!({ "id": "scout", "kind": "agent" }))).await.unwrap_err();
    assert_eq!(kind, "an agent's kind is set when it is created and cannot change");
    assert_eq!(act(&rig, TASK, agent("save_definition", json!({ "id": "scout", "body": " " }))).await.unwrap_err(), "definition.body must not be empty");
    assert_eq!(act(&rig, TASK, agent("save_definition", json!({ "body": "x" }))).await.unwrap_err(), "An existing definition identity is required");
    assert_eq!(act(&rig, TASK, agent("save_definition", json!({ "id": "ghost", "body": "x" }))).await.unwrap_err(), "agent \"ghost\" not found");
}

#[tokio::test]
async fn deleting_an_agent_archives_it_and_restoring_brings_it_back() {
    let rig = rig().await;
    act(&rig, MIXY, agent("create_definition", json!({ "name": "Scout", "body": "Look around" }))).await.unwrap();
    let ids = ["scout".to_owned()];
    assert_eq!(rig.agents.presence(&ids).await.unwrap()["scout"], mixdog_core_rooms::rooms::home::Presence::Present);

    let deleted = act(&rig, MIXY, json!({ "action": "delete_definition", "definitionKind": "agent", "name": "scout" })).await.unwrap();
    assert_eq!((deleted["id"].clone(), deleted["deleted"].clone(), deleted["revertedToBuiltIn"].clone()), (json!("scout"), json!(true), json!(false)));
    assert!(
        deleted["recovery"]
            .as_str()
            .unwrap()
            .starts_with("A custom agent or bot is archived with its chat; its schedules and webhooks are paused and hidden, unchanged.")
    );
    assert_eq!(rig.agents.presence(&ids).await.unwrap()["scout"], mixdog_core_rooms::rooms::home::Presence::Deleted);

    let restored = act(&rig, MIXY, json!({ "action": "restore_definition", "definitionKind": "agent", "name": " scout " })).await.unwrap();
    assert_eq!(restored, json!({ "restored": "scout", "note": "Its chat is back, and its routines run again as they were." }));
    assert_eq!(rig.agents.presence(&ids).await.unwrap()["scout"], mixdog_core_rooms::rooms::home::Presence::Present);
}

// ---- workflow -------------------------------------------------------------------------------

#[tokio::test]
async fn a_workflow_is_read_created_saved_and_deleted_through_the_workflow_service() {
    let rig = rig().await;
    let workflow = |action: &str, extra: Value| {
        let mut args = json!({ "action": action, "definitionKind": "workflow" });
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        args
    };
    let read = act(&rig, TASK, workflow("read_definition", json!({ "name": "mine" }))).await.unwrap();
    assert_eq!(read["body"], "old");
    assert_eq!(rig.services.last(), ("config/getWorkflowPack".to_owned(), json!({ "workflowId": "mine" })));

    // A new workflow is sent as given.
    act(&rig, TASK, workflow("create_definition", json!({ "definition": { "id": "fresh", "name": "Fresh", "body": "b" } }))).await.unwrap();
    assert_eq!(rig.services.last_mutation(), ("config/createWorkflow".to_owned(), json!({ "payload": { "id": "fresh", "name": "Fresh", "body": "b" } })));

    // An edit is the stored pack's definition fields under the edit, saved under the pack's own id.
    rig.services.log.lock().unwrap().clear();
    act(&rig, TASK, workflow("save_definition", json!({ "definition": { "name": "mine", "body": "new" } }))).await.unwrap();
    assert_eq!(rig.services.calls(), ["config/getWorkflowPack", "config/saveWorkflowPack"]);
    assert_eq!(
        rig.services.last_mutation().1,
        json!({ "payload": { "id": "mine", "originalName": "x", "name": "mine", "description": "d", "body": "new" } }),
        "`extra` is no definition field and is not carried"
    );
}

// ---- skills -----------------------------------------------------------------------------------

#[tokio::test]
async fn a_skill_of_the_user_is_added_and_saved_but_never_deleted() {
    let rig = rig().await;
    let skill = |action: &str, definition: Value| json!({ "action": action, "definitionKind": "skill", "definition": definition });
    act(&rig, TASK, skill("create_definition", json!({ "name": "fresh", "body": "b", "description": "d" }))).await.unwrap();
    assert_eq!(rig.services.last_mutation(), ("skills/addSkill".to_owned(), json!({ "input": { "name": "fresh", "body": "b", "description": "d" } })));

    act(&rig, TASK, skill("save_definition", json!({ "name": "mine", "body": "b2" }))).await.unwrap();
    assert_eq!(
        rig.services.last_mutation(),
        (
            "skills/saveSkill".to_owned(),
            json!({ "input": { "originalName": "mine", "name": "mine", "description": "Mine d", "body": "b2", "whenToUse": "w", "toolDependencies": ["shell"] } })
        )
    );
    rig.services.log.lock().unwrap().clear();
    let error = act(&rig, TASK, json!({ "action": "delete_definition", "definitionKind": "skill", "name": "mine" })).await.unwrap_err();
    assert_eq!(error, "Skill deletion is not supported; use set_disabled_skills");
    assert!(rig.services.calls().is_empty());
}

fn read_mixy(name: &str) -> Value {
    json!({ "action": "read_definition", "definitionKind": "agent", "name": name })
}

/// Mixy has no definition: her instructions (`MIXY.md`, the instructions service's `role`/`mixy` text) and persona are
/// read with their revisions and saved one per call against them; a save against a moved-on or missing revision writes
/// nothing.
#[tokio::test]
async fn mixys_instructions_and_persona_round_trip_against_their_revisions() {
    let rig = rig().await;
    let before = act(&rig, MIXY, read_mixy("lead")).await.unwrap();
    assert_eq!((before["id"].clone(), before["body"].clone(), before["persona"].clone()), (json!("lead"), json!("Shipped way."), json!("")));
    assert_eq!(before["revision"], "rev:Shipped way.", "the instructions service's revision");
    assert_eq!(act(&rig, MIXY, read_mixy(" Mixy ")).await.unwrap(), before, "her other stable id reads her too");

    let body =
        act(&rig, MIXY, agent("save_definition", json!({ "id": "lead", "body": "Keep it short.", "expectedRevision": before["revision"] }))).await.unwrap();
    assert_eq!(
        rig.services.last_mutation(),
        (
            "instructions/saveInstructionFile".to_owned(),
            json!({ "input": { "group": "role", "id": "mixy", "body": "Keep it short.", "expectedRevision": "rev:Shipped way." } })
        )
    );
    assert_eq!((body["body"].clone(), body["revision"].clone()), (json!("Keep it short."), json!("rev:Keep it short.")));
    let persona =
        act(&rig, MIXY, agent("save_definition", json!({ "id": "lead", "persona": "Warm.", "expectedRevision": before["personaRevision"] }))).await.unwrap();
    assert_eq!(persona["persona"], "Warm.");
    let after = act(&rig, MIXY, read_mixy("lead")).await.unwrap();
    assert_eq!((after["body"].clone(), after["persona"].clone()), (json!("Keep it short."), json!("Warm.")));
    assert_eq!((after["revision"].clone(), after["personaRevision"].clone()), (body["revision"].clone(), persona["personaRevision"].clone()));

    // Saved against the texts as they read before: refused, and nothing changes.
    let stale = act(&rig, MIXY, agent("save_definition", json!({ "id": "lead", "body": "Ramble.", "expectedRevision": before["revision"] }))).await;
    assert_eq!(stale.unwrap_err(), "INSTRUCTION_FILE_CONFLICT: \"mixy\" changed since it was loaded");
    let stale = act(&rig, MIXY, agent("save_definition", json!({ "id": "lead", "persona": "Cold.", "expectedRevision": before["personaRevision"] }))).await;
    assert_eq!(stale.unwrap_err(), "INSTRUCTION_FILE_CONFLICT: \"PERSONA.md\" changed since it was loaded");
    let missing = act(&rig, MIXY, agent("save_definition", json!({ "id": "lead", "body": "Ramble." }))).await.unwrap_err();
    assert!(missing.starts_with("definition.expectedRevision is required"), "{missing}");
    let both = json!({ "id": "lead", "body": "a", "persona": "b", "expectedRevision": after["revision"] });
    assert_eq!(act(&rig, MIXY, agent("save_definition", both)).await.unwrap_err(), "Save one of Mixy's texts per call: definition.body or definition.persona");
    let unchanged = act(&rig, MIXY, read_mixy("lead")).await.unwrap();
    assert_eq!((unchanged["body"].clone(), unchanged["persona"].clone()), (json!("Keep it short."), json!("Warm.")));
}

#[tokio::test]
async fn mixy_cannot_be_created_deleted_or_restored() {
    let rig = rig().await;
    let refused = |action: &str| {
        format!("Mixy (the representative agent) cannot be created, deleted or restored (setup {action}); only her body and persona are read and saved")
    };
    let create = agent("create_definition", json!({ "name": "Mixy", "body": "b" }));
    assert_eq!(act(&rig, MIXY, create).await.unwrap_err(), refused("create_definition"));
    let create_id = agent("create_definition", json!({ "id": "lead", "name": "Other", "body": "b" }));
    assert_eq!(act(&rig, MIXY, create_id).await.unwrap_err(), refused("create_definition"));
    for (action, name) in [("delete_definition", "lead"), ("restore_definition", "mixy")] {
        let args = json!({ "action": action, "definitionKind": "agent", "name": name });
        assert_eq!(act(&rig, MIXY, args).await.unwrap_err(), refused(action));
    }
    assert!(rig.agents.rows().await.unwrap().iter().all(|row| row.id != "lead"));
}
