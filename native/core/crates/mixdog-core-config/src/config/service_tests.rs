use mixdog_core_api::mock::MockStatePublisher;

use super::*;
use crate::config::ConfigLanes;
use crate::config::NoEffects;
use crate::config::SettingsEnv;

/// A setter's `TypeError` (Node `settings-builtin-tools-api.mjs` `installBuiltinFeature`) and its plain `Error`
/// (`heartbeat-interval.mjs` `requireHeartbeatIntervalMinutes`) reach the window as their message and no code, which
/// an `invalidParams` answer would not carry.
#[test]
fn a_setter_error_answers_its_message() {
    let type_error = "Built-in feature must be git, memory, office, tidy, localProvider, or autoEffort.";
    let error = "heartbeat interval must be one of 30, 60, 120, 240 minutes";
    for (thrown, text) in [(ToolModulesError::InvalidArgument(type_error.into()), type_error), (ToolModulesError::Failed(error.into()), error)] {
        match tool(Err(thrown)) {
            Err(CoreError::DomainError { code: None, message: Some(message), .. }) => assert_eq!(&*message, text),
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn a_setter_refusal_with_a_code_answers_that_code() {
    let refused = ToolModulesError::Refused { code: "JUDGE_ADDRESS_INVALID", message: "why".into() };
    match tool(Err(refused)) {
        Err(CoreError::DomainError { code, message, .. }) => assert_eq!((code.as_deref(), message.as_deref()), (Some("JUDGE_ADDRESS_INVALID"), Some("why"))),
        other => panic!("{other:?}"),
    }
}

/// `setProfile(input)`: the wire carries the object as the `input` param next to `opId`, and the
/// answer and a later `getProfile` show what it set.
#[tokio::test]
async fn set_profile_applies_the_input_param() {
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let (config, _) = Config::open(dir.path().join("mixdog-config.json"), Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    let env: SettingsEnv = Arc::new(|_| None);
    let settings = Settings::new(config, Arc::new(NoEffects), env);

    let params = json!({ "opId": "op-1", "input": { "title": "Harness", "language": "en", "experienceLevel": "expert" } });
    let set = settings_call(&settings, "config/setProfile", &params, false).await.unwrap();
    assert_eq!((set["title"].as_str(), set["language"].as_str(), set["experienceLevel"].as_str()), (Some("Harness"), Some("en"), Some("expert")));
    assert_eq!(settings_call(&settings, "config/getProfile", &json!({}), false).await.unwrap(), set);
}
/// `setSystemShell(input)`: the desktop sends `{ opId, input: { command } }` (Node `input.command`),
/// not a flat `command`.
#[tokio::test]
async fn set_system_shell_applies_the_input_param() {
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let (config, _) = Config::open(dir.path().join("mixdog-config.json"), Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    let env: SettingsEnv = Arc::new(|_| None);
    let settings = Settings::new(config, Arc::new(NoEffects), env);

    let params = json!({ "opId": "op-1", "input": { "command": "powershell.exe" } });
    let set = settings_call(&settings, "config/setSystemShell", &params, false).await.unwrap();
    assert_eq!(set["command"], "powershell.exe");
    assert_eq!(settings_call(&settings, "config/getSystemShell", &json!({}), false).await.unwrap()["command"], "powershell.exe");
}
/// `setWorktreeSettings(patch)` stores what Node's `saveConfigAndAdopt` stores (settings-worktree-api.mjs, "defaults are not
/// stored"): only the values that differ from the defaults, and no section once every value is back at its default.
#[tokio::test]
async fn set_worktree_settings_stores_only_what_differs_from_the_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mixdog-config.json");
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let (config, _) = Config::open(file.clone(), Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    let stored = || serde_json::from_slice::<Value>(&std::fs::read(&file).unwrap()).unwrap()["agent"].get("worktree").cloned();

    let set = set_worktree_settings(&config, &json!({ "maxWorktrees": 5, "branchPrefix": "ft/" })).await.unwrap();
    assert_eq!((set["maxWorktrees"].as_u64(), set["branchPrefix"].as_str(), set["unusedDays"].as_u64()), (Some(5), Some("ft/"), Some(30)));
    assert_eq!(stored(), Some(json!({ "branchPrefix": "ft/", "maxWorktrees": 5 })));

    set_worktree_settings(&config, &json!({ "maxWorktrees": 15, "branchPrefix": "" })).await.unwrap();
    assert_eq!(stored(), None);
    assert_eq!(worktree_view(&config)["maxWorktrees"], 15);
}
/// Input audit #150: a paired phone writes only the config keys Node's relay methods wrote. Each write below is one the
/// desktop makes (it succeeds from a local connection); from a relay connection it is refused before anything is applied:
/// the file and every value stay as they were. The writes Node's relay made, and the Markdown default view, pass.
#[tokio::test]
async fn a_relay_write_outside_nodes_relay_methods_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mixdog-config.json");
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let (config, _) = Config::open(file.clone(), Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    value_write(&config, &json!({ "opId": "op-0", "path": "desktop.keepAwake", "value": false }), false).await.unwrap();
    let refused = [
        json!({ "path": "remote.enabled", "value": false }),
        json!({ "path": "desktop.browserPermissions", "value": { "defaults": { "camera": "allow" }, "sites": [] } }),
        json!({ "path": "desktop.browserCookieAutoImport", "value": { "enabled": false, "profileId": "" } }),
        json!({ "path": "desktop.notificationVolume", "value": 10 }),
        json!({ "path": "desktop.sessionAutoDeleteDays", "value": 0 }),
        json!({ "path": "desktop.sessionAutoDeleteCheckpoints", "value": false }),
        json!({ "path": "desktop.sessionAutoDeleteCheckpoints", "value": true, "announce": "desktop" }),
        json!({ "path": "desktop.activityRailPins", "value": ["sessions"], "mode": "initializeIfMissing" }),
        json!({ "path": "quotaAutoResume", "value": { "enabled": true } }),
        json!({ "path": "toolPolicy.mode", "value": "allow" }),
        json!({ "path": "notifications.devices.pc", "value": { "scope": "off" } }),
        // An announcement Node's relay never made: another scope, or `desktop` after a write that was no `updateSetting`.
        json!({ "path": "desktop.keepAwake", "value": true, "announce": "git" }),
        json!({ "path": "desktop.activityRailPins", "value": ["sessions"], "announce": "desktop" }),
    ];
    for edit in refused {
        let params = json!({ "opId": "op-1", "path": edit["path"], "value": edit["value"], "mode": edit.get("mode"), "announce": edit.get("announce") });
        let before = (std::fs::read(&file).unwrap(), config.full());
        match value_write(&config, &params, true).await {
            Err(CoreError::DomainError { code, .. }) => assert_eq!(code.as_deref(), Some("REMOTE_DESKTOP_ONLY"), "{edit}"),
            other => panic!("{edit}: a phone's write was not refused: {other:?}"),
        }
        assert_eq!((std::fs::read(&file).unwrap(), config.full()), before, "{edit}: the refused write changed the config");
        value_write(&config, &params, false).await.unwrap_or_else(|error| panic!("{edit}: the desktop's write failed: {error:?}"));
    }
    for edit in [
        json!({ "path": "desktop.keepAwake", "value": true }),
        json!({ "path": "desktop.editor.markdownDefaultView", "value": "source", "announce": "desktop" }),
        json!({ "path": "agent.autoClear.enabled", "value": false }),
        json!({ "path": "desktop.activityRailPins", "value": ["sessions", "agents"] }),
        json!({ "path": "desktop.diskNoticeDismissedAt", "value": 1_800_000_000_000_i64 }),
        json!({ "path": "desktop.diskNoticeDismissedAt", "value": { "volume": "C:", "at": 1_800_000_000_000_i64 } }),
        json!({ "path": "desktop.statsAsked", "value": true }),
        json!({ "path": "desktop.releaseSeen", "value": "1.5.0" }),
        json!({ "path": "quotaAutoResume", "value": false }),
        json!({ "path": "notifications.devices.dev1", "value": { "scope": "off" }, "mode": "mergePatch" }),
        json!({ "path": "notifications.overrides", "value": { "target": { "kind": "session", "id": "s1" }, "setting": { "mode": "always" } }, "mode": "setConversation" }),
    ] {
        let params = json!({ "opId": "op-2", "path": edit["path"], "value": edit["value"], "mode": edit.get("mode"), "announce": edit.get("announce") });
        value_write(&config, &params, true).await.unwrap_or_else(|error| panic!("{edit}: a phone's own write failed: {error:?}"));
    }
}

/// Two notices every client shows once: what one of them wrote stands for all, is pushed to all, and only goes up.
#[tokio::test]
async fn a_question_answered_and_news_seen_on_one_device_are_so_on_all() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mixdog-config.json");
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let publisher = Arc::new(MockStatePublisher::default());
    let (config, _) = Config::open(file.clone(), publisher.clone(), lanes).await.unwrap();
    let write = async |path: &str, value: Value| value_write(&config, &json!({ "opId": "op-1", "path": path, "value": value }), true).await;
    for (value, seen) in
        [("1.5.0", "1.5.0"), ("1.10.0-beta.2", "1.10.0-beta.2"), ("1.10.0-beta.1", "1.10.0-beta.2"), ("1.9.9", "1.10.0-beta.2"), ("1.10.0", "1.10.0")]
    {
        let answer = write("desktop.releaseSeen", json!(value)).await.unwrap();
        assert_eq!(answer["values"], json!([seen]), "{value}");
    }
    write("desktop.statsAsked", json!(true)).await.unwrap();
    for (path, value) in [("desktop.statsAsked", json!(false)), ("desktop.releaseSeen", json!(null)), ("desktop.releaseSeen", json!("new"))] {
        assert!(matches!(write(path, value).await, Err(CoreError::InvalidParams { .. })), "{path}");
    }
    let stands = json!({ "releaseSeen": "1.10.0", "statsAsked": true });
    let (section, key, change) = publisher.published().last().unwrap().clone();
    let mixdog_core_api::state::SectionChange::Set(pushed) = change else { panic!("{change:?}") };
    assert_eq!((section, key.as_deref()), (mixdog_protocol::SectionName::Config, Some("desktop")));
    assert_eq!(serde_json::from_slice::<Value>(&pushed).unwrap(), stands);
    let (reopened, _) = Config::open(file, Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    assert_eq!(reopened.get("desktop"), Some(stands));
}

/// `ui/providerModels/announce` tells every client the trimmed origin, once; an origin that is not a string, is blank or is longer than
/// 128 UTF-16 units is refused and tells no one.
#[tokio::test]
async fn a_provider_models_announcement_carries_the_trimmed_origin_and_a_bad_origin_announces_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let (config, _) = Config::open(dir.path().join("mixdog-config.json"), Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    let announced = Arc::new(std::sync::Mutex::new(Vec::<(String, Value)>::new()));
    let sink = announced.clone();
    config.announce_to(Arc::new(move |method, params| sink.lock().unwrap().push((method.to_owned(), params))));
    let origin = "o".repeat(128);
    announce_provider_models(&config, &json!({ "origin": format!("  {origin}  ") })).unwrap();
    assert_eq!(*announced.lock().unwrap(), vec![("ui/providerModels/changed".to_owned(), json!({ "origin": origin }))]);
    announced.lock().unwrap().clear();
    for bad in [json!("o".repeat(129)), json!("   "), json!(7)] {
        assert!(announce_provider_models(&config, &json!({ "origin": bad })).is_err(), "{bad}");
    }
    assert!(announced.lock().unwrap().is_empty());
}

#[tokio::test]
async fn session_auto_delete_checkpoints_writes_through_desktop_settings_path() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mixdog-config.json");
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let (config, _) = Config::open(file, Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
    let path = mixdog_protocol::config::keys::DESKTOP_SESSION_AUTO_DELETE_CHECKPOINTS;

    let saved = value_write(&config, &json!({ "opId": "op-1", "path": path, "value": false, "announce": "desktop" }), false).await.unwrap();
    assert_eq!(saved["values"], json!([false]));
    assert_eq!(saved["config"]["desktop"]["sessionAutoDeleteCheckpoints"], json!(false));
    assert!(!config.session_auto_delete_checkpoints());

    match value_write(&config, &json!({ "opId": "op-2", "path": path, "value": "true", "announce": "desktop" }), false).await {
        Err(CoreError::InvalidParams { path: rejected, .. }) => assert_eq!(&*rejected, path),
        other => panic!("expected invalidParams, got {other:?}"),
    }
    for relay_params in [
        json!({ "opId": "op-r1", "path": path, "value": true }),
        json!({ "opId": "op-r2", "path": path, "value": true, "announce": "desktop" }),
        json!({ "opId": "op-r3", "path": path, "value": true, "mode": "initializeIfMissing" }),
    ] {
        match value_write(&config, &relay_params, true).await {
            Err(CoreError::DomainError { code, .. }) => assert_eq!(code.as_deref(), Some("REMOTE_DESKTOP_ONLY"), "{relay_params}"),
            other => panic!("{relay_params}: expected REMOTE_DESKTOP_ONLY, got {other:?}"),
        }
    }
    assert!(!config.session_auto_delete_checkpoints());

    let restored = value_write(&config, &json!({ "opId": "op-3", "path": path, "value": true, "announce": "desktop" }), false).await.unwrap();
    assert_eq!(restored["values"], json!([null]));
    assert!(restored["config"]["desktop"].get("sessionAutoDeleteCheckpoints").is_none());
    assert!(config.session_auto_delete_checkpoints());
}

/// What `config/read` and a settings write answer (the write also to a phone) is the published view: no MCP credential.
#[tokio::test]
async fn a_read_or_a_write_of_the_settings_answers_no_mcp_credential() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mixdog-config.json");
    let agent = json!({ "mcpServers": { "s": { "command": "node", "env": { "TOKEN": "mcp-secret" } } }, "compaction": { "auto": false } });
    std::fs::write(&file, json!({ "agent": agent }).to_string()).unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let (config, _) = Config::open(file, Arc::new(MockStatePublisher::default()), lanes).await.unwrap();

    let written = value_write(&config, &json!({ "opId": "op-1", "path": "agent.autoClear.enabled", "value": false }), true).await.unwrap();
    assert_eq!(written["config"]["agent"], json!({ "compaction": { "auto": false }, "autoClear": { "enabled": false } }));
    let zoom = value_write(&config, &json!({ "opId": "op-2", "path": "desktop.zoom", "value": 1 }), false).await.unwrap();
    assert_eq!(zoom["config"]["agent"], written["config"]["agent"]);

    let all = read(&config, &json!({})).unwrap();
    assert_eq!(all["config"]["agent"], written["config"]["agent"]);
    let keys = json!({ "keys": ["agent", "agent.mcpServers", "agent.compaction.auto", "desktop"] });
    let named = read(&config, &keys).unwrap();
    assert_eq!(named["config"]["agent"], written["config"]["agent"]);
    assert_eq!(named["config"]["agent.compaction.auto"], json!(false));
    assert!(!named.to_string().contains("mcp-secret"), "{named}");

    // A write answers its paths as stored, so none may reach the credentials.
    for path in ["agent", "agent.mcpServers", "agent.mcpServers.s.env", "providers.openai.apiKey"] {
        for value in [json!({}), Value::Null] {
            let edits = vec![
                ConfigEdit { path: "desktop.keepAwake".into(), value: json!(false), mode: ConfigWriteMode::Replace },
                ConfigEdit { path: path.into(), value, mode: ConfigWriteMode::Replace },
            ];
            assert!(matches!(write(&config, edits, None).await, Err(CoreError::InvalidParams { path: refused, .. }) if *refused == *path), "{path}");
        }
    }
    assert_eq!(config.agent()["mcpServers"], agent["mcpServers"]);
}
