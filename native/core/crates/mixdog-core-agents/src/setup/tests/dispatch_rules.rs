//! The setup tool's dispatcher: who may change settings, what a receipt says, which actions the
//! dispatcher itself serves (voice, the desktop-hosted features, `open`, `status`) and how it
//! answers an action nobody owns.

use std::sync::Mutex;

use serde_json::Value;
use serde_json::json;

use super::*;

/// An owner that accepts the actions the gate tests name and answers that it ran.
struct Accepts;

#[async_trait]
impl SetupActions for Accepts {
    fn actions(&self) -> &'static [&'static str] {
        &[
            "create_definition",
            "delete_definition",
            "set_agent_route",
            "run_automation",
            "set_automation_enabled",
            "delete_automation",
            "save_automation",
            "read_definition",
            "connect_connector",
            "read_harness_text",
            "save_harness_text",
        ]
    }
    async fn run(&self, call: &SetupCall<'_>) -> Result<Value, PortError> {
        Ok(json!({ "ran": call.action }))
    }
}

fn as_caller(world: &World, who: &str) {
    *world.caller.lock().unwrap() = who.to_owned();
}

/// A dispatcher over a fresh config; `who` calls.
async fn gate(dir: &Path, world: &Arc<World>) -> SetupService {
    let (service, ..) = settings_service(dir, json!({ "agent": {}, "desktop": { "zoom": 1 } }), world, false).await;
    service.with_actions(Arc::new(Accepts))
}

#[tokio::test]
async fn a_room_member_a_background_run_and_an_unattended_run_cannot_change_settings() {
    let dir = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let service = gate(dir.path(), &world).await;
    let change = json!({ "action": "set_ai_session_titles", "enabled": true });
    for (who, refusal) in [
        ("room", "A group-room member cannot change settings (setup set_ai_session_titles)"),
        ("headless", "A background run cannot change settings (setup set_ai_session_titles)"),
        // A human session that cannot be opened has no caller record: a background run.
        ("open_fails", "A background run cannot change settings (setup set_ai_session_titles)"),
        ("unattended", "An unattended run cannot change settings (setup set_ai_session_titles)"),
    ] {
        as_caller(&world, who);
        assert_eq!(settings_call(&service, &change).await.unwrap_err(), refusal, "{who}");
    }
    // Reading is open to all of them.
    as_caller(&world, "headless");
    let status = settings_call(&service, &json!({ "action": "status", "domain": "capabilities" })).await.unwrap();
    assert_eq!(status["domain"], "capabilities");
}

#[tokio::test]
async fn an_unattended_run_may_only_manage_automations_and_its_own_agents_route() {
    let dir = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let service = gate(dir.path(), &world).await;
    as_caller(&world, "unattended");
    for args in [
        json!({ "action": "run_automation" }),
        json!({ "action": "save_automation" }),
        json!({ "action": "set_automation_enabled", "enabled": true }),
        json!({ "action": "delete_automation" }),
        json!({ "action": "set_agent_route", "agent": "helper" }),
    ] {
        assert!(settings_call(&service, &args).await.is_ok(), "{args}");
    }
    let other = settings_call(&service, &json!({ "action": "set_agent_route", "agent": "someone-else" })).await.unwrap_err();
    assert_eq!(other, "This thread manages only its own agent's settings (setup set_agent_route)");
}

#[tokio::test]
async fn an_agents_thread_changes_only_its_own_settings() {
    let dir = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let service = gate(dir.path(), &world).await;
    as_caller(&world, "agent");
    let own = |agent: &str| json!({ "action": "set_agent_route", "agent": agent });
    assert!(settings_call(&service, &own("helper")).await.is_ok());
    assert!(settings_call(&service, &own("  helper ")).await.is_ok(), "the name is trimmed");
    assert_eq!(settings_call(&service, &own("writer")).await.unwrap_err(), "This thread manages only its own agent's settings (setup set_agent_route)");
    assert!(settings_call(&service, &json!({ "action": "set_agent_route" })).await.is_err(), "no name is not the agent's own");
    // A human's session is not bound to one agent.
    as_caller(&world, "human");
    assert!(settings_call(&service, &own("writer")).await.is_ok());
}

#[tokio::test]
async fn a_heartbeat_turn_only_pauses_a_routine_or_runs_one() {
    let dir = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let service = gate(dir.path(), &world).await;
    as_caller(&world, "heartbeat");
    let refused = |action: &str| {
        format!("A heartbeat turn only pauses a routine or runs one again (setup {action} is refused); propose other changes with session action suggest")
    };
    let read_refused =
        |action: &str| format!("A heartbeat turn cannot read setup state (setup {action} is refused); inspect routines with session action bots");
    assert!(settings_call(&service, &json!({ "action": "run_automation" })).await.is_ok());
    assert!(settings_call(&service, &json!({ "action": "set_automation_enabled", "enabled": false })).await.is_ok());
    assert_eq!(settings_call(&service, &json!({ "action": "set_automation_enabled", "enabled": true })).await.unwrap_err(), refused("set_automation_enabled"));
    assert_eq!(settings_call(&service, &json!({ "action": "delete_automation" })).await.unwrap_err(), refused("delete_automation"));
    // Reading is refused with a read-specific message pointing to session bots.
    assert_eq!(settings_call(&service, &json!({ "action": "status" })).await.unwrap_err(), read_refused("status"));
}

#[tokio::test]
async fn an_agent_definition_changes_only_from_mixy_the_person_or_a_session_acting_as_her() {
    let dir = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let service = gate(dir.path(), &world).await;
    let create = json!({ "action": "create_definition", "definitionKind": "agent", "definition": { "body": "b" } });
    let denied = "Only Mixy (the representative agent) can create, edit or delete agents (setup create_definition); ask the user to do it with Mixy or in the Agents settings";
    for (who, allowed) in [("human", true), ("mixy_acting", true), ("acting", false), ("agent", false)] {
        as_caller(&world, who);
        match settings_call(&service, &create).await {
            Ok(_) => assert!(allowed, "{who} was let through"),
            Err(error) => assert!(!allowed && error == denied, "{who}: {error}"),
        }
    }
    // The rule is about agents: a workflow definition is open to an agent's thread.
    as_caller(&world, "agent");
    let workflow = json!({ "action": "create_definition", "definitionKind": "workflow", "definition": { "body": "b" } });
    assert!(settings_call(&service, &workflow).await.is_ok());
    // A room member and a background run are told what they are, not what Mixy is.
    as_caller(&world, "room");
    assert_eq!(settings_call(&service, &create).await.unwrap_err(), "A group-room member cannot change settings (setup create_definition)");
}

#[tokio::test]
async fn a_harness_text_is_saved_only_from_mixy_or_the_persons_own_session_and_read_by_any() {
    let dir = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let service = gate(dir.path(), &world).await;
    let save = json!({ "action": "save_harness_text", "harnessText": { "group": "role", "id": "lead", "body": "b", "expectedRevision": "r" } });
    let denied = "Only Mixy (the representative agent) or the user's own session can change harness instruction texts (setup save_harness_text); ask the user to do it with Mixy or in Settings → Harness configuration";
    for (who, refusal) in [
        ("human", None),
        ("mixy_acting", None),
        // Another bot's chat, and an agent's thread (a bot or a sub-agent).
        ("acting", Some(denied.to_owned())),
        ("agent", Some(denied.to_owned())),
        ("unattended", Some("An unattended run cannot change settings (setup save_harness_text)".to_owned())),
        ("room", Some("A group-room member cannot change settings (setup save_harness_text)".to_owned())),
        ("headless", Some("A background run cannot change settings (setup save_harness_text)".to_owned())),
        // The heartbeat of this world runs as an agent's thread: the editor rule refuses it before the heartbeat rule.
        ("heartbeat", Some(denied.to_owned())),
    ] {
        as_caller(&world, who);
        match (settings_call(&service, &save).await, refusal) {
            (Ok(saved), None) => assert_eq!(saved["ran"], "save_harness_text", "{who}"),
            (Err(error), Some(refusal)) => assert_eq!(error, refusal, "{who}"),
            (other, refusal) => panic!("{who}: {other:?}, expected {refusal:?}"),
        }
    }
    // Reading changes nothing: an agent's thread may read.
    as_caller(&world, "agent");
    let read = settings_call(&service, &json!({ "action": "read_harness_text", "harnessText": { "group": "role", "id": "lead" } })).await.unwrap();
    assert_eq!(read, json!({ "ran": "read_harness_text" }));
}

#[tokio::test]
async fn the_github_connector_is_refused_before_anything_else_whoever_asks() {
    let dir = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let service = gate(dir.path(), &world).await;
    let message = "GitHub uses the signed-in GitHub CLI; no connector needed. Use gh in the shell or Settings → Git.";
    for who in ["human", "headless"] {
        as_caller(&world, who);
        for name in ["github", " GitHub "] {
            assert_eq!(settings_call(&service, &json!({ "action": "connect_connector", "connector": name })).await.unwrap_err(), message);
        }
    }
    assert!(settings_call(&service, &json!({ "action": "connect_connector", "connector": "gmail" })).await.is_ok());
}

fn answered(approved: bool) -> mixdog_protocol::ApprovalResolution {
    mixdog_protocol::ApprovalResolution::Decided {
        decision: mixdog_protocol::ToolApprovalDecision {
            approved,
            reason: None,
            answers: None,
            reply: None,
            response: None,
            edited_args: None,
            remember: None,
            scope: None,
        },
        device: "phone".into(),
        connection_kind: mixdog_protocol::ConnectionKind::Phone,
        at: 1,
    }
}

/// `set_desktop_settings` with `patch` over the `stored` desktop settings, inside a turn whose gate answers `answer`;
/// also answers the requests that reached the gate.
async fn set_desktop(
    stored: Value,
    patch: Value,
    answer: mixdog_protocol::ApprovalResolution,
) -> (Result<Value, String>, Vec<mixdog_core_api::domain::approval::ApprovalAsk>) {
    use mixdog_tools::orch::service::{CallApprovals, with_call_approvals};

    let dir = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    as_caller(&world, "agent");
    let (service, ..) = settings_service(dir.path(), json!({ "agent": {}, "desktop": stored }), &world, false).await;
    let gate = Arc::new(mixdog_core_api::domain::mock::MockApprovalGate { script: Mutex::new([answer].into()), asks: Mutex::default() });
    let approvals = CallApprovals { gate: gate.clone(), call_id: mixdog_protocol::ToolCallId::from("call-1") };
    let args = json!({ "action": "set_desktop_settings", "desktop": patch });
    let result = with_call_approvals(approvals, settings_call(&service, &args)).await;
    let asks = std::mem::take(&mut *gate.asks.lock().unwrap());
    (result, asks)
}

#[tokio::test]
async fn turning_a_saved_login_switch_on_runs_only_after_the_user_approves_once() {
    for (key, name) in [("browserAutoSignIn", "Auto login"), ("saveChatLogins", "Save logins entered in chat")] {
        let (result, asks) = set_desktop(json!({ key: false }), json!({ key: true }), answered(true)).await;
        assert_eq!(result.unwrap()["desktopHandled"], "set_desktop_settings", "{key}");
        assert_eq!(asks.len(), 1, "{key}");
        assert_eq!(asks[0].reason.as_deref(), Some(format!("The agent wants to turn on: {name}").as_str()));
        assert_eq!(asks[0].payload["args"]["desktop"], json!({ key: true }));
        assert!(asks[0].remember.is_empty() && asks[0].payload["grantAction"].is_null(), "nothing is remembered");
    }
}

#[tokio::test]
async fn a_saved_login_switch_the_user_did_not_approve_keeps_the_whole_change_out() {
    use mixdog_protocol::ApprovalResolution;
    for (answer, why) in [
        (answered(false), "the user did not approve it"),
        (ApprovalResolution::Withdrawn { at: 1 }, "the user did not approve it"),
        (ApprovalResolution::TimedOut { at: 1 }, "the approval card timed out"),
        (ApprovalResolution::Unavailable { at: 1 }, "nobody is here to approve it"),
    ] {
        let (result, _) = set_desktop(json!({ "browserAutoSignIn": false }), json!({ "keepAwake": true, "browserAutoSignIn": true }), answer).await;
        assert_eq!(result.unwrap_err(), format!("Auto login stays off and nothing was changed: {why}. The user can turn it on in Settings → Authentication."));
    }
}

#[tokio::test]
async fn turning_a_saved_login_switch_on_outside_a_turn_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    as_caller(&world, "human");
    let (service, ..) = settings_service(dir.path(), json!({ "agent": {}, "desktop": { "browserAutoSignIn": false } }), &world, false).await;
    let args = json!({ "action": "set_desktop_settings", "desktop": { "browserAutoSignIn": true } });
    assert!(settings_call(&service, &args).await.unwrap_err().contains("nobody is here to approve it"));
}

#[tokio::test]
async fn turning_a_saved_login_switch_off_or_leaving_it_on_asks_nobody() {
    for (stored, patch) in [
        (json!({}), json!({ "browserAutoSignIn": false, "saveChatLogins": false })),
        (json!({ "browserAutoSignIn": false }), json!({ "browserAutoSignIn": false })),
        (json!({}), json!({ "browserAutoSignIn": true })),
        (json!({ "browserAutoSignIn": false }), json!({ "keepAwake": true })),
    ] {
        let (result, asks) = set_desktop(stored, patch.clone(), answered(false)).await;
        assert_eq!(result.unwrap()["echo"]["desktop"], patch);
        assert!(asks.is_empty(), "{patch}");
    }
}
