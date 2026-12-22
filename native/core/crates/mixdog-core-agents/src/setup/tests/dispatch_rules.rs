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
async fn a_saved_setting_answers_a_receipt_and_a_read_or_a_background_action_does_not() {
    let dir = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let service = gate(dir.path(), &world).await;
    as_caller(&world, "human");
    let saved = settings_call(&service, &json!({ "action": "set_ai_session_titles", "enabled": false })).await.unwrap();
    let keys: Vec<&str> = saved.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(&keys[..3], ["saved", "scope", "appliesTo"], "the receipt leads with its own fields, then the result's");
    assert_eq!((saved["saved"].clone(), saved["scope"].clone()), (json!(true), json!("installation")));
    assert_eq!(saved["appliesTo"], "titles generated from now on; existing titles are unchanged");
    assert_eq!(saved["aiSessionTitles"], false);

    // Definitions carry their own per-action appliesTo instead of the generic default.
    let other = settings_call(&service, &json!({ "action": "create_definition", "definitionKind": "agent", "definition": { "body": "b" } })).await.unwrap();
    assert_eq!(other["appliesTo"], "that definition now; running conversations see changes from their next turn");

    // Starting work is not saving a setting.
    let started = settings_call(&service, &json!({ "action": "run_automation" })).await.unwrap();
    assert!(started.get("saved").is_none() && started["scope"] == "installation" && started["ran"] == "run_automation");
    // A read answers the bare result.
    let read = settings_call(&service, &json!({ "action": "read_definition" })).await.unwrap();
    assert_eq!(read, json!({ "ran": "read_definition" }));
}

#[test]
fn every_mutating_setup_action_has_an_explicit_applies_to_and_mcp_is_not_new_sessions() {
    assert_eq!(applies_to("set_mcp_enabled"), "connectors now; running conversations see tool changes from their next turn");
    let table: serde_json::Map<String, Value> = serde_json::from_str(include_str!("../../../../mixdog-tools/src/orch/defs/setup_fields.json")).unwrap();
    for action in table.keys() {
        if READ_ONLY.contains(&action.as_str()) {
            continue;
        }
        assert_ne!(applies_to(action), "new sessions unless appliedToCurrentSession is true", "setup action `{action}` fell back to default appliesTo");
    }
}

#[test]
fn setup_guide_only_names_valid_open_targets() {
    let guide = include_str!("../../../../../../../src/defaults/skills/setup-guide/SKILL.md");
    let mut found = Vec::new();
    for chunk in guide.split("`open ").skip(1) {
        let target = chunk.split('`').next().unwrap().trim();
        found.push(target);
        assert!(OPEN_TARGETS.iter().any(|(name, _)| *name == target), "setup-guide names invalid open target `{target}`");
    }
    assert!(found.contains(&"workflow"), "expected setup-guide to reference `open workflow`, found {found:?}");
}

#[test]
fn actions_reference_uses_compact_list_without_padded_mutation_table() {
    let actions = include_str!("../../../../../../../src/defaults/skills/setup/references/actions.md");
    assert!(actions.len() < 44_000, "actions.md should stay compact without padded table whitespace, got {} bytes", actions.len());
    assert!(actions.contains("- `set_route`"), "mutation map should list actions as bullets");
    assert!(!actions.contains("| ---"), "actions.md should not contain a padded markdown table");
}

#[tokio::test]
async fn an_action_nobody_owns_is_unavailable_and_a_missing_action_is_invalid() {
    let dir = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let service = gate(dir.path(), &world).await;
    as_caller(&world, "human");
    assert_eq!(
        settings_call(&service, &json!({ "action": "set_hook_rule_enabled" })).await.unwrap_err(),
        "setup set_hook_rule_enabled has no owner registered"
    );
    for args in [json!({}), json!({ "action": "  " }), json!({ "action": 3 })] {
        assert_eq!(settings_call(&service, &args).await.unwrap_err(), "action must be one of the setup actions", "{args}");
    }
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

#[tokio::test]
async fn voice_must_end_in_the_state_asked_for() {
    let dir = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let service = gate(dir.path(), &world).await;
    as_caller(&world, "human");
    let toggle = |enabled: bool| json!({ "action": "set_builtin_enabled", "name": "voice", "enabled": enabled });
    let on = settings_call(&service, &toggle(true)).await.unwrap();
    assert_eq!(on["voice"], json!({ "enabled": true, "installed": true, "components": { "whisper": true } }));
    assert_eq!(on["appliesTo"], "channel voice transcription and Desktop dictation now");
    // `install_builtin` of voice enables it too.
    let installed = settings_call(&service, &json!({ "action": "install_builtin", "name": "voice" })).await.unwrap();
    assert_eq!(installed["voice"]["enabled"], true);

    // The install failed: not enabled, and the reason is passed on.
    *world.voice.lock().unwrap() = "fail".into();
    assert_eq!(settings_call(&service, &toggle(true)).await.unwrap_err(), "Voice did not reach the requested installed and enabled state: download failed");
    // Turning it off needs only the switch to be off.
    assert_eq!(settings_call(&service, &toggle(false)).await.unwrap()["voice"]["enabled"], false);
    // A runtime that answered the opposite and gave no reason.
    *world.voice.lock().unwrap() = "silent".into();
    assert_eq!(settings_call(&service, &toggle(true)).await.unwrap_err(), "Voice did not reach the requested installed and enabled state");
    assert_eq!(settings_call(&service, &toggle(false)).await.unwrap_err(), "Voice did not reach the requested disabled state");
}

#[tokio::test]
async fn the_desktop_features_and_the_desktop_actions_go_to_the_window_and_say_so_when_none_takes_them() {
    let dir = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let service = gate(dir.path(), &world).await;
    as_caller(&world, "human");
    // Browser and computer run in the window; with none attached nothing changed.
    for name in ["browser", "computer"] {
        let error = settings_call(&service, &json!({ "action": "set_builtin_enabled", "name": name, "enabled": true })).await.unwrap_err();
        assert_eq!(error, "setup: no attached Desktop surface; nothing was changed", "{name}");
    }
    let forwarded = settings_call(&service, &json!({ "action": "save_project", "project": { "path": "/p" } })).await.unwrap();
    assert_eq!(forwarded["desktopHandled"], "save_project");
    assert_eq!(forwarded["echo"]["project"]["path"], "/p", "the request goes to the window whole");
    assert_eq!(forwarded["saved"], true);
}

#[tokio::test]
async fn a_toggle_names_a_known_feature_and_a_boolean() {
    let dir = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    let service = gate(dir.path(), &world).await;
    as_caller(&world, "human");
    let refused = |args: Value| {
        let service = &service;
        async move { settings_call(service, &args).await.unwrap_err() }
    };
    assert!(refused(json!({ "action": "set_builtin_enabled", "name": "memory", "enabled": true })).await.starts_with("name must be one of git, office, tidy"));
    assert!(refused(json!({ "action": "install_builtin", "name": "media" })).await.starts_with("name must be one of git, memory, office"));
    assert_eq!(refused(json!({ "action": "set_memory_enabled", "enabled": "yes" })).await, "enabled (boolean) is required");
    assert_eq!(refused(json!({ "action": "set_recap_enabled" })).await, "enabled (boolean) is required");
    assert!(refused(json!({ "action": "set_instruction_files", "instructionFiles": "everything" })).await.starts_with("instructionFiles must be one of"));
    assert!(refused(json!({ "action": "set_auto_effort_base", "autoEffortBase": "" })).await.starts_with("autoEffortBase must be one of"));
}

// ---- open -----------------------------------------------------------------------------------

#[tokio::test]
async fn open_navigates_an_attached_ui_and_otherwise_tells_where_to_go() {
    let dir = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    as_caller(&world, "human");
    let (service, ..) = settings_service(dir.path(), json!({ "agent": {}, "desktop": { "zoom": 1 } }), &world, false).await;
    let taking = Arc::new(OpenUi(true, Mutex::default()));
    let service = service.with_ui(taking.clone());
    let opened = settings_call_on(&service, "sess_a", &json!({ "action": "open", "target": " mcp " })).await.unwrap();
    assert_eq!(opened["opened"], true);
    assert_eq!(opened["target"], "mcp");
    assert_eq!(opened["note"], "The attached app navigated to this surface; the user completes the step there.");
    assert_eq!(*taking.1.lock().unwrap(), [("sess_a".to_owned(), "mcp".to_owned())]);

    // A session with no id has no UI to drive.
    let none = settings_call_on(&service, "", &json!({ "action": "open", "target": "mcp" })).await.unwrap();
    assert_eq!(none["opened"], false);
    assert_eq!(taking.1.lock().unwrap().len(), 1, "no navigation for a session-less call");
    assert_eq!(none["note"], "No interactive UI is attached to this session. Tell the user where to go: Desktop: Extensions → Connectors tab · TUI: /mcp");

    let declining = Arc::new(OpenUi(false, Mutex::default()));
    let second = tempfile::tempdir().unwrap();
    let (service, ..) = settings_service(second.path(), json!({ "agent": {} }), &world, false).await;
    let service = service.with_ui(declining);
    let declined = settings_call_on(&service, "sess_a", &json!({ "action": "open", "target": "theme" })).await.unwrap();
    assert_eq!(declined["opened"], false);
    assert!(declined["note"].as_str().unwrap().ends_with("Desktop: Settings → Theme · TUI: /theme"));

    let error = settings_call_on(&service, "sess_a", &json!({ "action": "open", "target": "bogus" })).await.unwrap_err();
    assert!(error.starts_with("target must be one of settings, providers, model, websearch"), "{error}");
    assert!(error.ends_with("voice, connection"), "{error}");
}

// ---- status ---------------------------------------------------------------------------------

/// Answers its domain with what it was asked, so a test sees what the dispatcher passed on.
struct Echo;

#[async_trait]
impl StatusReader for Echo {
    fn domains(&self) -> &'static [&'static str] {
        &["mcp"]
    }
    async fn read(&self, domain: &str, detail: bool, thread: &ThreadId) -> Result<Value, PortError> {
        Ok(json!({ "asked": domain, "detail": detail, "thread": thread.as_str(), "domain": "overwritten" }))
    }
}

/// A window that takes every request and answers what it was asked.
struct Window;

#[async_trait]
impl SetupDesktop for Window {
    async fn request(&self, _: &ThreadId, args: &Value) -> Result<DesktopAnswer, PortError> {
        Ok(DesktopAnswer::Done(json!({ "window": args })))
    }
}

#[tokio::test]
async fn status_answers_the_domain_asked_and_says_so_when_a_domain_has_no_reader() {
    let dir = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    as_caller(&world, "human");
    let (service, ..) = settings_service(dir.path(), json!({ "agent": {} }), &world, false).await;
    let service = service.with_status(Arc::new(Echo));

    let answered = settings_call_on(&service, "sess_a", &json!({ "action": "status", "domain": " mcp ", "detail": true })).await.unwrap();
    assert_eq!(answered["asked"], "mcp");
    assert_eq!(answered["detail"], true);
    assert_eq!(answered["thread"], "sess_a");
    assert_eq!(answered["domain"], "overwritten", "the reader's own fields follow `domain`");
    assert_eq!(answered.as_object().unwrap().keys().next().unwrap(), "domain");
    // Only `detail: true` itself asks for detail.
    let truthy = settings_call_on(&service, "sess_a", &json!({ "action": "status", "domain": "mcp", "detail": "yes" })).await.unwrap();
    assert_eq!(truthy["detail"], false);

    // No domain is the summary, which nobody registered here.
    let summary = settings_call(&service, &json!({ "action": "status" })).await.unwrap_err();
    assert_eq!(summary, "the summary status reader is not wired");
    let unknown = settings_call(&service, &json!({ "action": "status", "domain": "weather" })).await.unwrap_err();
    assert!(unknown.starts_with("domain must be one of summary, model, agents, workflow"), "{unknown}");
    // The capabilities table needs no reader.
    let capabilities = settings_call(&service, &json!({ "action": "status", "domain": "capabilities" })).await.unwrap();
    assert_eq!(capabilities["domain"], "capabilities");
    assert!(capabilities.as_object().unwrap().len() > 1);
}

#[tokio::test]
async fn the_desktop_domains_of_status_are_read_by_the_window() {
    let dir = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    as_caller(&world, "human");
    let (service, ..) = settings_service(dir.path(), json!({ "agent": {} }), &world, false).await;
    // `Desktop` of the shared fixture claims no status request.
    let error = settings_call(&service, &json!({ "action": "status", "domain": "appearance" })).await.unwrap_err();
    assert_eq!(error, "setup: no attached Desktop surface; nothing was changed");

    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let publisher = Arc::new(MockStatePublisher::default());
    let (config, _) = Config::open(dir.path().join("window.json"), publisher.clone(), lanes).await.unwrap();
    let modules = ToolModules::with_env(config.clone(), Arc::new(Host(watch::channel(0).0)), publisher, CancellationToken::new(), Arc::new(|_| None));
    let service = SetupService::new(config, modules, Arc::new(Callers(world.clone())), Arc::new(Window), Arc::new(Voice(world)));
    for domain in ["desktop", "appearance", "projects", "connection"] {
        let shown = settings_call(&service, &json!({ "action": "status", "domain": domain })).await.unwrap();
        assert_eq!(shown["domain"], domain);
        assert_eq!(shown["window"], json!({ "action": "status", "domain": domain }));
    }
}

struct MissingGitHost(watch::Sender<u64>);

#[async_trait]
impl ToolModulesHost for MissingGitHost {
    async fn external(&self) -> External {
        External {
            embedding_info: json!({ "model": "m" }),
            onnx_supported: true,
            git_available: Some(false),
            local_provider: json!({ "runtime": { "installed": true } }),
            installation_command_error: None,
            effort_judge: EffortJudgeState { available: true, installing: false, ready: false, last_error: json!(""), info: json!({}) },
        }
    }
    fn changes(&self) -> watch::Receiver<u64> {
        self.0.subscribe()
    }
    async fn prepare_builtin_feature(&self, _: &str, _: Option<&[String]>) -> Result<Option<Value>, String> {
        Ok(None)
    }
    async fn stop_local_provider_server(&self) {}
    async fn sync_local_provider_registry(&self, _: bool) {}
    async fn shutdown_effort_judge(&self) {}
    fn invalidate_context_status_cache(&self) {}
    fn invalidate_pre_session_tool_surface(&self) {}
}

#[tokio::test]
async fn builtin_toggle_reports_git_missing_note_and_errors_on_overridden_toggles() {
    let dir = tempfile::tempdir().unwrap();
    let world = Arc::new(World::default());
    as_caller(&world, "human");
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let publisher = Arc::new(MockStatePublisher::default());
    let (config, _) = Config::open(dir.path().join("git-missing.json"), publisher.clone(), lanes).await.unwrap();
    let cancel = CancellationToken::new();
    let modules = ToolModules::with_env(
        config.clone(),
        Arc::new(MissingGitHost(watch::channel(0).0)),
        publisher.clone(),
        cancel.clone(),
        Arc::new(|name| (name == "MIXDOG_FEATURE_OFFICE").then(|| "0".to_owned())),
    );
    let service = SetupService::new(config.clone(), modules, Arc::new(Callers(world.clone())), Arc::new(Desktop), Arc::new(Voice(world)));

    // Without local git (gh-only machine), setup saves the preference and returns a receipt that states
    // both that it was saved and that Git was not found (no bare `saved:true`, no error).
    let git_receipt = settings_call(&service, &json!({ "action": "set_builtin_enabled", "name": "git", "enabled": true })).await.unwrap();
    assert_eq!(git_receipt["saved"], true);
    assert_eq!(git_receipt["git"]["enabled"], true);
    assert_eq!(git_receipt["git"]["installed"], true);
    assert_eq!(git_receipt["git"]["localGitAvailable"], false);
    assert_eq!(git_receipt["git"]["localGitUnavailableCode"], "notFound");
    assert!(git_receipt["git"]["localGitUnavailableReason"].as_str().unwrap().contains("Git"));
    let note = git_receipt["note"].as_str().expect("receipt must explain local git is missing");
    assert!(note.contains("saved") || note.contains("Saved"), "expected saved wording, got: {note}");
    assert!(note.contains("Git") && note.contains("not found"), "expected git-not-found wording, got: {note}");
    assert_eq!(config.agent()["modules"]["git"]["enabled"], true);

    // An env-overridden feature saves the preference and answers truthfully that the named variable overrides it.
    let office_receipt = settings_call(&service, &json!({ "action": "set_builtin_enabled", "name": "office", "enabled": true })).await.unwrap();
    assert_eq!(office_receipt["saved"], true);
    assert_eq!(office_receipt["office"]["enabled"], false);
    assert_eq!(config.agent()["modules"]["office"]["enabled"], true);
    let office_note = office_receipt["note"].as_str().expect("receipt must explain the env override");
    assert!(office_note.contains("saved") || office_note.contains("Saved"), "expected saved wording, got: {office_note}");
    assert!(office_note.contains("MIXDOG_FEATURE_OFFICE") && office_note.contains("office"), "expected env override wording, got: {office_note}");
    cancel.cancel();
}

struct TestWorkflowHost;

#[async_trait]
impl mixdog_core_config::workflow::WorkflowHost for TestWorkflowHost {
    fn main_route(&self) -> Value {
        json!({})
    }
    async fn adopt_lead_route(&self, _: Value) {}
    async fn custom_agent_ids(&self) -> Vec<String> {
        Vec::new()
    }
    fn provider_available(&self, _: &str) -> bool {
        true
    }
    fn require_local_provider_management(&self) -> Result<(), String> {
        Ok(())
    }
    fn normalize_stored_custom_config(&self, entry: &Value) -> Result<Value, String> {
        Ok(entry.clone())
    }
    async fn after_credential_change(&self) {}
    async fn ensure_providers_ready(&self, _: Map<String, Value>) -> Result<(), String> {
        Ok(())
    }
    async fn lookup_model_meta(&self, _: &str, _: &str) -> Option<Value> {
        None
    }
    fn web_search_capable(&self, _: &str, _: Option<&Value>) -> bool {
        false
    }
    fn fast_capable(&self, _: &str, _: Option<&Value>, _: Option<&str>, _: Option<&Value>) -> bool {
        false
    }
    fn web_search_route_saved(&self, _: &Value) {}
}

struct LiveWorkflowFacts(Arc<mixdog_core_config::workflow::WorkflowConfig>);

#[async_trait]
impl WorkflowFacts for LiveWorkflowFacts {
    fn web_search_route(&self) -> Result<Value, PortError> {
        self.0.web_search_route().map_err(|error| PortError::Failed { capability: "setup".into(), message: error.to_string() })
    }
    async fn onboarding(&self) -> Result<Value, PortError> {
        self.0.onboarding_status().await.map_err(|error| PortError::Failed { capability: "setup".into(), message: error.to_string() })
    }
    async fn workflows(&self) -> Result<Value, PortError> {
        self.0.list_workflows().await.map_err(|error| PortError::Failed { capability: "setup".into(), message: error.to_string() })
    }
}

struct UnusedDomainCalls;

#[async_trait]
impl DomainCalls for UnusedDomainCalls {
    async fn call(&self, method: &'static str, _: Value) -> Result<Value, CoreError> {
        panic!("unexpected domain call {method}")
    }
}

struct UnusedDomainService;

#[async_trait]
impl mixdog_core_api::service::DomainService for UnusedDomainService {
    fn methods(&self) -> &'static [&'static str] {
        &[]
    }
    async fn call(&self, req: mixdog_core_api::CoreRequest) -> Result<mixdog_core_api::Reply, CoreError> {
        panic!("unexpected service call {}", req.method.as_str())
    }
    fn notify(&self, _: mixdog_core_api::ids::Method, _: Value, _: mixdog_core_api::ids::ConnectionId) -> mixdog_core_api::service::Admit {
        unreachable!("no notifications")
    }
}

struct UnusedAgentEvidence;

#[async_trait]
impl crate::agents::AgentEvidence for UnusedAgentEvidence {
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

fn setup_tool_ctx(cwd: &Path, call_id: &str) -> mixdog_core_api::domain::tool::ToolContext {
    let tokens = mixdog_rt::testing::tokens();
    mixdog_core_api::domain::tool::ToolContext {
        call_id: mixdog_protocol::ToolCallId::from(call_id),
        thread_id: ThreadId::from("sess_lead_1"),
        turn_id: mixdog_protocol::TurnId::from("turn_1"),
        tool: "setup".into(),
        cwd: AbsPath::new(cwd).unwrap(),
        surface: SurfaceKind::Lead,
        cancel: CancellationToken::new(),
        deadline: None,
        progress: Arc::new(mixdog_core_api::domain::mock::MockProgress::default()),
        io: mixdog_core_api::domain::tool::ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
        approvals: Arc::new(mixdog_core_api::domain::mock::MockApprovalGate::default()),
        files: Arc::new(mixdog_core_api::domain::mock::MockFileService::default()),
        processes: Arc::new(mixdog_core_api::domain::mock::MockProcessManager::default()),
        options: Default::default(),
        review: None,
    }
}

async fn setup_tool_call(tool: &mixdog_tools::orch::service::ServiceTool, cwd: &Path, call_id: &str, args: Value) -> Value {
    use mixdog_core_api::domain::tool::Tool;
    let ctx = setup_tool_ctx(cwd, call_id);
    let out = tool.call(&ctx, args).await.unwrap_or_else(|error| panic!("setup call {call_id} failed: {error:?}"));
    let ToolPart::Text(text) = &out.parts[0] else { panic!("expected text part") };
    serde_json::from_str(text).unwrap()
}

/// Regression test for #520: workflow `create_definition`, `save_definition` and `delete_definition`
/// through `ServiceTool::setup` -> `SetupService` -> `DefinitionSetup` against the real `WorkflowConfig`
/// (`OpScopes`) supply an op id and reflect in `status workflow`, while direct calls without an op id remain refused.
#[tokio::test]
async fn workflow_definitions_are_created_saved_and_deleted_through_the_setup_tool() {
    let dir = tempfile::tempdir().unwrap();
    let (root, data) = (dir.path().join("root"), dir.path().join("data"));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&data).unwrap();
    let world = Arc::new(World::default());
    as_caller(&world, "human");
    let tokens = mixdog_rt::testing::tokens();
    let (service, config, _) = settings_service(dir.path(), json!({ "agent": {}, "desktop": { "zoom": 1 } }), &world, false).await;
    let ops = mixdog_core_base::support::testing::scopes(dir.path(), "workflow").await;
    let workflow = mixdog_core_config::workflow::WorkflowConfig::new(
        config.clone(),
        mixdog_core_config::workflow::WorkflowPaths { root: root.clone(), data: data.clone() },
        Arc::new(TestWorkflowHost),
        ops,
        &tokens,
    );
    let agents = Arc::new(crate::agents::AgentDefinitions::new(
        root,
        data.clone(),
        tokens.interactive_io,
        mixdog_core_config::config::AgentRoutes::new(config, data),
        Arc::new(UnusedAgentEvidence),
        Arc::new(|| Value::Null),
        dir.path().join("task"),
    ));
    let callers = Arc::new(Callers(world));
    let workflow_service: Arc<dyn mixdog_core_api::service::DomainService> = workflow.clone();
    let setup = service
        .with_actions(Arc::new(DefinitionSetup::new(agents, callers, workflow_service, Arc::new(UnusedDomainService), Arc::new(UnusedDomainService))))
        .with_status(Arc::new(WorkflowStatus::new(Arc::new(LiveWorkflowFacts(workflow.clone())), Arc::new(UnusedDomainCalls))));
    let tool = mixdog_tools::orch::service::ServiceTool::setup(Arc::new(setup));

    // Direct callers of WorkflowConfig without an op id are still refused.
    let missing_op = workflow
        .call(&mixdog_core_api::CoreRequest {
            method: mixdog_core_api::ids::Method("config/createWorkflow"),
            params: json!({ "payload": { "id": "direct", "name": "Direct", "body": "b" } }),
            op: None,
            ctx: mixdog_core_api::call::CallContext::internal("test"),
        })
        .await
        .unwrap_err();
    assert!(matches!(missing_op, CoreError::OpIdRequired), "expected OpIdRequired, got {missing_op:?}");

    // `create_definition` for a workflow succeeds through the setup tool and appears in `status workflow`.
    let create_args = json!({
        "action": "create_definition",
        "definitionKind": "workflow",
        "definition": { "id": "release-flow", "name": "Release Flow", "description": "Ships a release", "body": "Run checks then tag." }
    });
    let created = setup_tool_call(&tool, dir.path(), "call_create_1", create_args).await;
    assert_eq!(created["saved"], true);
    assert_eq!(created["id"], "release-flow");
    assert_eq!(created["name"], "Release Flow");

    // A create without an explicit id takes its id from the name.
    let slug_args = json!({
        "action": "create_definition",
        "definitionKind": "workflow",
        "definition": { "name": "Auto Slug", "description": "No id", "body": "Steps." }
    });
    let first_slug = setup_tool_call(&tool, dir.path(), "call_slug_1", slug_args).await;
    assert_eq!(first_slug["id"], "auto-slug");

    // A second distinct tool call creates another workflow without an opId conflict.
    let second = setup_tool_call(
        &tool,
        dir.path(),
        "call_create_2",
        json!({
            "action": "create_definition",
            "definitionKind": "workflow",
            "definition": { "id": "triage-flow", "name": "Triage Flow", "description": "Triages issues", "body": "Inspect and label." }
        }),
    )
    .await;
    assert_eq!(second["id"], "triage-flow");

    let status = setup_tool_call(&tool, dir.path(), "call_status_1", json!({ "action": "status", "domain": "workflow" })).await;
    let workflow_ids: Vec<&str> = status["workflows"].as_array().unwrap().iter().filter_map(|row| row["id"].as_str()).collect();
    assert!(workflow_ids.contains(&"release-flow"), "expected release-flow in {workflow_ids:?}");
    assert!(workflow_ids.contains(&"triage-flow"), "expected triage-flow in {workflow_ids:?}");

    // `save_definition` updates the workflow.
    let save_args = json!({
        "action": "save_definition",
        "definitionKind": "workflow",
        "definition": { "id": "release-flow", "body": "Run checks, verify notes, then tag." }
    });
    let saved = setup_tool_call(&tool, dir.path(), "call_save_1", save_args).await;
    assert_eq!(saved["saved"], true);
    assert_eq!(saved["body"], "Run checks, verify notes, then tag.");

    // `delete_definition` deletes the workflow (requiring both req.op and params.opId).
    let delete_args = json!({ "action": "delete_definition", "definitionKind": "workflow", "name": "release-flow" });
    let deleted = setup_tool_call(&tool, dir.path(), "call_delete_1", delete_args).await;
    assert_eq!(deleted["deleted"], true);

    let after_delete = setup_tool_call(&tool, dir.path(), "call_status_2", json!({ "action": "status", "domain": "workflow" })).await;
    let remaining_ids: Vec<&str> = after_delete["workflows"].as_array().unwrap().iter().filter_map(|row| row["id"].as_str()).collect();
    assert!(!remaining_ids.contains(&"release-flow"), "release-flow should be deleted: {remaining_ids:?}");
}

/// The turn's approval gate: keeps each request and answers it as scripted.
struct SavedLoginGate {
    asks: Mutex<Vec<mixdog_core_api::domain::approval::ApprovalAsk>>,
    answer: mixdog_protocol::ApprovalResolution,
}

#[async_trait]
impl mixdog_core_api::domain::approval::ApprovalGate for SavedLoginGate {
    async fn request(&self, ask: mixdog_core_api::domain::approval::ApprovalAsk) -> mixdog_protocol::ApprovalResolution {
        self.asks.lock().unwrap().push(ask);
        self.answer.clone()
    }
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
    let gate = Arc::new(SavedLoginGate { asks: Mutex::default(), answer });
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
