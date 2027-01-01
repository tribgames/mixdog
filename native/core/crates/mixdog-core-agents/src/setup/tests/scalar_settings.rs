//! The scalar setting actions: the argument rules each applies before it writes, what it stores
//! and the answer it gives.

use serde_json::json;

use super::*;

async fn human_service(dir: &Path, pending: bool) -> (SetupService, Config, Arc<mixdog_core_base::quota_resume::QuotaResumeStore>) {
    let world = Arc::new(World::default());
    *world.caller.lock().unwrap() = "human".into();
    settings_service(dir, json!({ "agent": {}, "desktop": { "zoom": 1 } }), &world, pending).await
}

#[tokio::test]
async fn the_switches_store_what_was_asked_and_answer_it() {
    let dir = tempfile::tempdir().unwrap();
    let (service, config, _) = human_service(dir.path(), false).await;

    let titles = settings_call(&service, &json!({ "action": "set_ai_session_titles", "enabled": false })).await.unwrap();
    assert_eq!(titles["aiSessionTitles"], false);
    assert_eq!(config.agent()["aiSessionTitles"], false);

    let heartbeat = settings_call(&service, &json!({ "action": "set_heartbeat_enabled", "enabled": true })).await.unwrap();
    assert_eq!(heartbeat["heartbeat"], true);
    assert_eq!(config.agent()["heartbeat"], true);
    assert_eq!(heartbeat["appliesTo"], applies_to("set_heartbeat_enabled"));

    let reactions = settings_call(&service, &json!({ "action": "set_reactions_enabled", "enabled": false })).await.unwrap();
    assert_eq!(reactions["reactions"], false);
    assert_eq!(config.agent()["reactions"], false);

    // `enabled` must be a boolean: a word is not one.
    for action in ["set_ai_session_titles", "set_heartbeat_enabled", "set_reactions_enabled", "set_auto_update", "set_quota_auto_resume"] {
        let error = settings_call(&service, &json!({ "action": action, "enabled": "yes" })).await.unwrap_err();
        assert_eq!(error, "enabled (boolean) is required", "{action}");
    }
}

#[tokio::test]
async fn turning_quota_auto_resume_off_drops_the_pending_resumes_and_on_keeps_them() {
    let dir = tempfile::tempdir().unwrap();
    let (service, config, store) = human_service(dir.path(), true).await;
    assert_eq!(store.list().len(), 1);
    let on = settings_call(&service, &json!({ "action": "set_quota_auto_resume", "enabled": true })).await.unwrap();
    assert_eq!(on["quotaAutoResume"], true);
    assert_eq!(on["appliesTo"], "subsequent usage-limit stops; turning it off cancels automatic resumes, not ones the user reserved");
    assert_eq!(store.list().len(), 1, "turning it on drops nothing");
    assert!(config.quota_auto_resume_enabled());

    let off = settings_call(&service, &json!({ "action": "set_quota_auto_resume", "enabled": false })).await.unwrap();
    assert_eq!(off["quotaAutoResume"], false);
    assert!(store.list().is_empty(), "the pending resume was dropped");
    assert!(!config.quota_auto_resume_enabled());
}

#[tokio::test]
async fn an_agent_cannot_turn_on_allow_all_actions_and_a_warned_option_needs_the_persons_acceptance() {
    let dir = tempfile::tempdir().unwrap();
    let (service, config, _) = human_service(dir.path(), false).await;
    let option = |name: &str, enabled: bool, accepted: Option<bool>| {
        let mut args = json!({ "action": "set_developer_option", "name": name, "enabled": enabled });
        if let Some(accepted) = accepted {
            args["riskAccepted"] = json!(accepted);
        }
        args
    };
    assert_eq!(settings_call(&service, &option("nope", true, None)).await.unwrap_err(), "Unknown developer option \"nope\"; read status developer");
    assert_eq!(
        settings_call(&service, &option("allowAllActions", true, Some(true))).await.unwrap_err(),
        "\"Allow all actions\" cannot be turned on by an agent; only the person can turn it on in Settings → Developer options.",
        "accepting the risk is no help: the person turns this on"
    );
    let unaccepted = settings_call(&service, &option("cursorOAuth", true, None)).await.unwrap_err();
    assert!(unaccepted.starts_with("Enabling Cursor requires riskAccepted:true after the user explicitly accepts: "), "{unaccepted}");
    assert!(config.agent().get("developer").is_none(), "nothing was stored");

    let accepted = settings_call(&service, &option("cursorOAuth", true, Some(true))).await.unwrap();
    let cursor = accepted["developer"]["sections"][1]["options"].as_array().unwrap().iter().find(|o| o["id"] == "cursorOAuth").unwrap().clone();
    assert_eq!(cursor["enabled"], true);
    // Turning a warned option off needs no acceptance.
    let off = settings_call(&service, &option("cursorOAuth", false, None)).await.unwrap();
    assert_eq!(off["developer"]["sections"][1]["options"][1]["enabled"], false);
    // The registry is not an object: a missing name is the text "undefined".
    let unnamed = settings_call(&service, &json!({ "action": "set_developer_option", "enabled": true })).await.unwrap_err();
    assert_eq!(unnamed, "Unknown developer option \"undefined\"; read status developer");
}

#[tokio::test]
async fn auto_clears_the_system_shell_and_a_command_is_stored_unquoted() {
    let dir = tempfile::tempdir().unwrap();
    let (service, config, _) = human_service(dir.path(), false).await;
    let shell = |command: &str| json!({ "action": "set_system_shell", "command": command });
    #[cfg(windows)]
    let (command, quoted) = ("pwsh.exe", "\"pwsh.exe\"");
    #[cfg(not(windows))]
    let (command, quoted) = ("/bin/zsh", "'/bin/zsh'");

    let set = settings_call(&service, &shell(quoted)).await.unwrap();
    assert_eq!((set["command"].clone(), set["source"].clone()), (json!(command), json!("config")));
    assert_eq!(config.agent()["shell"]["command"], command);

    for clear in ["auto", " AUTO ", ""] {
        let cleared = settings_call(&service, &shell(clear)).await.unwrap();
        assert_eq!((cleared["command"].clone(), cleared["source"].clone()), (json!(""), json!("auto")), "{clear:?}");
        settings_call(&service, &shell(command)).await.unwrap();
    }
}

async fn service_called_by(dir: &Path, caller: &str) -> (SetupService, Config) {
    let world = Arc::new(World::default());
    *world.caller.lock().unwrap() = caller.into();
    std::fs::create_dir_all(dir.join("bots")).unwrap();
    std::fs::write(dir.join("bots/migration.json"), r#"{"version":1,"bots":["helper","other"]}"#).unwrap();
    let (service, config, _) = settings_service(dir, json!({ "agent": {}, "desktop": { "zoom": 1 } }), &world, false).await;
    (service, config)
}

#[tokio::test]
async fn a_bot_cannot_raise_the_handoff_limit_and_the_person_can() {
    let args = json!({ "action": "set_desktop_settings", "desktop": { "botHandoffLimit": 20 } });
    let dir = tempfile::tempdir().unwrap();
    let (bot, _) = service_called_by(dir.path(), "agent").await;
    let refused = settings_call(&bot, &args).await.unwrap_err();
    assert!(refused.contains("bot handoff limit"), "{refused}");
    let dir = tempfile::tempdir().unwrap();
    let (person, _) = service_called_by(dir.path(), "human").await;
    assert_eq!(settings_call(&person, &args).await.unwrap()["desktopHandled"], "set_desktop_settings");
}

#[tokio::test]
async fn a_bot_sets_only_the_check_ins_it_names_as_its_own() {
    let dir = tempfile::tempdir().unwrap();
    let (service, config) = service_called_by(dir.path(), "agent").await;
    let on = |agent: Option<&str>| {
        let mut args = json!({ "action": "set_heartbeat_enabled", "enabled": true });
        if let Some(agent) = agent {
            args["agent"] = json!(agent);
        }
        args
    };
    for agent in [None, Some("other"), Some("lead")] {
        let refused = settings_call(&service, &on(agent)).await.unwrap_err();
        assert!(refused.contains("only its own agent"), "{agent:?}: {refused}");
    }
    assert!(config.agent().get("heartbeat").is_none() && config.agent().get("heartbeatBots").is_none());
    let saved = settings_call(&service, &on(Some("helper"))).await.unwrap();
    assert_eq!(saved["previous"], json!({ "heartbeat": false }));
    assert_eq!(config.agent()["heartbeatBots"]["helper"]["heartbeat"], true);
    assert!(config.agent().get("heartbeat").is_none());
}

#[tokio::test]
async fn an_appearance_field_the_desktop_does_not_answer_is_not_reported_saved() {
    let dir = tempfile::tempdir().unwrap();
    let (service, _) = service_called_by(dir.path(), "human").await;
    let args = json!({ "action": "set_appearance", "appearance": { "theme": "dark", "messageList": false } });
    let receipt = settings_call(&service, &args).await.unwrap();
    assert_eq!((&receipt["saved"], &receipt["unsupported"]), (&json!(false), &json!(["messageList"])));
}
