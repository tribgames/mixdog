use std::sync::Mutex;

use mixdog_core_api::mock::MockStatePublisher;
use mixdog_protocol::SectionName;
use serde_json::Value;
use serde_json::json;

use super::*;
use crate::config::ConfigLanes;

struct MockHost {
    external: Mutex<External>,
    prepare_error: Mutex<Option<String>>,
    calls: Mutex<Vec<Value>>,
    tick: watch::Sender<u64>,
}

impl MockHost {
    fn new(external: External) -> Arc<Self> {
        Arc::new(Self { external: Mutex::new(external), prepare_error: Mutex::default(), calls: Mutex::default(), tick: watch::channel(0).0 })
    }

    fn record(&self, call: Value) {
        self.calls.lock().unwrap().push(call);
    }
}

#[async_trait]
impl ToolModulesHost for MockHost {
    async fn external(&self) -> External {
        self.external.lock().unwrap().clone()
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.tick.subscribe()
    }

    async fn prepare_builtin_feature(&self, name: &str, engines: Option<&[String]>) -> Result<Option<Value>, String> {
        self.record(match engines {
            Some(engines) => json!(["prepare", name, { "engines": engines }]),
            None => json!(["prepare", name]),
        });
        if let Some(error) = self.prepare_error.lock().unwrap().clone() {
            return Err(error);
        }
        Ok(None)
    }

    async fn stop_local_provider_server(&self) {
        self.record(json!(["stopServer"]));
    }

    async fn sync_local_provider_registry(&self, enabled: bool) {
        self.record(json!(["syncRegistry", enabled]));
    }

    async fn shutdown_effort_judge(&self) {
        // Node's call goes to the real judge client, which the recorder does not observe.
    }

    fn invalidate_context_status_cache(&self) {
        self.record(json!(["invalidateContext"]));
    }

    fn invalidate_pre_session_tool_surface(&self) {
        self.record(json!(["invalidateSurface"]));
    }
}

fn lanes() -> ConfigLanes {
    let tokens = mixdog_rt::testing::tokens();
    ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io }
}

async fn service(
    dir: &tempfile::TempDir,
    config: Option<&Value>,
    external: External,
    env: FeatureEnv,
) -> (Arc<ToolModules>, Arc<MockHost>, Arc<MockStatePublisher>, Config, CancellationToken) {
    let path = dir.path().join("mixdog-config.json");
    if let Some(config) = config {
        // The recorded configs are Node's flat agent config; on disk it is the `agent` section.
        std::fs::write(&path, serde_json::to_vec(&json!({ "agent": config })).unwrap()).unwrap();
    }
    let publisher = Arc::new(MockStatePublisher::default());
    let (config, _) = Config::open(path, publisher.clone(), lanes()).await.unwrap();
    let host = MockHost::new(external);
    let cancel = CancellationToken::new();
    let modules = ToolModules::with_env(config.clone(), host.clone(), publisher.clone(), cancel.clone(), env);
    (modules, host, publisher, config, cancel)
}

fn tool_modules_frames(publisher: &MockStatePublisher) -> usize {
    publisher.published().iter().filter(|(section, _, _)| *section == SectionName::ToolModules).count()
}

#[tokio::test]
async fn explicit_enable_does_not_accept_runtime_display_status_as_verification() {
    let dir = tempfile::tempdir().unwrap();
    let (modules, host, _, _, cancel) = service(&dir, None, plain_external(), Arc::new(|_| None)).await;
    *host.prepare_error.lock().unwrap() = Some("runtime verification failed".into());
    let error = modules.set_builtin_tool_enabled("localProvider", true).await.unwrap_err();
    assert_eq!(error.to_string(), "runtime verification failed");
    assert_eq!(modules.settings().await["localProvider"]["enabled"], false);
    assert_eq!(*host.calls.lock().unwrap(), [json!(["prepare", "localProvider"])]);
    cancel.cancel();
}

#[tokio::test]
async fn runtime_completion_activates_unless_off_was_saved_after_the_start() {
    use mixdog_services::local_provider::provider::ToolSettings;

    for concurrent_off in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (modules, host, _, config, cancel) = service(&dir, None, plain_external(), Arc::new(|_| None)).await;
        let epoch = modules.runtime_activation_epoch();
        if concurrent_off {
            modules.set_builtin_tool_enabled("localProvider", false).await.unwrap();
        }
        modules.runtime_installed(epoch).await.unwrap();
        let settings = modules.settings().await;
        assert_eq!(settings["localProvider"]["installed"], true);
        assert_eq!(settings["localProvider"]["enabled"], !concurrent_off);
        assert_eq!(config.agent()["providers"]["mixdog-local"]["enabled"], !concurrent_off);
        let calls = host.calls.lock().unwrap().clone();
        let expected = if concurrent_off { vec![json!(["stopServer"]), json!(["syncRegistry", false])] } else { vec![json!(["syncRegistry", true])] };
        assert_eq!(calls, expected);
        cancel.cancel();
    }
}

fn plain_external() -> External {
    External {
        embedding_info: json!({ "model": "m" }),
        onnx_supported: true,
        git_available: Some(true),
        local_provider: json!({ "runtime": { "installed": true } }),
        installation_command_error: None,
        effort_judge: EffortJudgeState { available: true, installing: false, ready: false, last_error: json!(""), info: json!({}) },
    }
}

/// A 1.4.5 profile holding only `agent.autoClear.enabled:false` (the desktop settings store's write, no install marker) is
/// grandfathered by Node's load. In the product every writer works from the config loaded from disk, so a first write by any of
/// them keeps Git, Memory and Office installed, as the next start reads them.
#[tokio::test]
async fn every_production_writer_keeps_the_three_on_an_autoclear_only_profile() {
    use mixdog_agent::compact::settings_service::AgentChange;
    use mixdog_agent::compact::settings_service::AgentConfigStore;

    let stored = json!({ "autoClear": { "enabled": false } });
    for writer in ["agent_store", "save_and_adopt", "tool_modules"] {
        let dir = tempfile::tempdir().unwrap();
        let (modules, _, _, config, cancel) = service(&dir, Some(&stored), plain_external(), Arc::new(|_| None)).await;
        assert_eq!(config.origin(), Origin::Loaded, "the product's handle");
        match writer {
            "agent_store" => {
                let change: AgentChange = Box::new(|agent| {
                    agent.insert("reactions".into(), json!(false));
                    Ok(())
                });
                AgentConfigStore::update(&config, change).await.unwrap();
            }
            "save_and_adopt" => {
                let before = config.agent();
                let mut after = before.clone();
                after.insert("reactions".into(), json!(false));
                crate::config::settings::save_and_adopt(&config, &before, &after).await.unwrap();
            }
            _ => {
                modules.set_instruction_files("claude").await.unwrap();
            }
        }
        cancel.cancel();
        // The next start: the file alone.
        let (reopened, _, _, config, cancel) = service(&dir, None, plain_external(), Arc::new(|_| None)).await;
        let panel = reopened.settings().await;
        for id in ["git", "memory", "office"] {
            assert_eq!(panel[id]["installed"], json!(true), "{writer}: {id}");
        }
        assert_eq!(panel["tidy"]["installed"], json!(false), "{writer}: tidy");
        assert!(config.agent()["builtins"].is_object(), "{writer}: the seed is stored");
        cancel.cancel();
    }
}

/// A fresh profile whose first agent write adds a user-mark key stays fresh: nothing is grandfathered afterwards.
#[tokio::test]
async fn a_first_write_on_a_fresh_profile_does_not_grandfather_it() {
    let dir = tempfile::tempdir().unwrap();
    let (modules, _, _, config, cancel) = service(&dir, None, plain_external(), Arc::new(|_| None)).await;
    let panel = modules.set_web_search_enabled(false).await.unwrap();
    for id in ["git", "memory", "office"] {
        assert_eq!(panel[id]["installed"], json!(false), "{id}");
    }
    assert_eq!(config.agent()["builtins"], json!({}));
    cancel.cancel();
}

#[tokio::test]
async fn a_setter_pushes_once_and_an_unchanged_value_pushes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (modules, _, publisher, _, cancel) = service(&dir, None, plain_external(), Arc::new(|_| None)).await;
    until(|| tool_modules_frames(&publisher) == 1).await;

    let value = modules.set_instruction_files("claude").await.unwrap();
    assert_eq!(value["instructionFiles"], "claude");
    assert_eq!(tool_modules_frames(&publisher), 2);
    modules.set_instruction_files("claude").await.unwrap();
    assert_eq!(tool_modules_frames(&publisher), 2);
    cancel.cancel();
}

async fn until(condition: impl Fn() -> bool) {
    while !condition() {
        tokio::task::yield_now().await;
    }
}

/// A status tick from the host and a config edit from any other writer both push; no timer.
#[tokio::test]
async fn host_status_and_other_config_writers_push_without_polling() {
    let dir = tempfile::tempdir().unwrap();
    let (modules, host, publisher, config, cancel) = service(&dir, None, plain_external(), Arc::new(|_| None)).await;
    until(|| tool_modules_frames(&publisher) == 1).await;

    host.external.lock().unwrap().local_provider = json!({ "runtime": { "installed": true }, "installations": [{ "phase": "model", "state": "running" }] });
    host.tick.send_modify(|tick| *tick += 1);
    until(|| tool_modules_frames(&publisher) == 2).await;

    config
        .update_agent(|doc| {
            doc.insert("autoEffortBase".into(), json!("low"));
            Ok(())
        })
        .await
        .unwrap();
    until(|| tool_modules_frames(&publisher) == 3).await;
    assert_eq!(modules.settings().await["autoEffortBase"], "low");

    cancel.cancel();
}

#[tokio::test]
async fn fresh_config_reports_auto_effort_inactive_with_high_base_and_explicit_enabled_activates_it() {
    let dir = tempfile::tempdir().unwrap();
    let (modules, _, _, config, cancel) = service(&dir, None, plain_external(), Arc::new(|_| None)).await;
    let fresh = modules.settings().await;
    assert!(!builtin_feature_active(&config.agent(), "autoEffort", &|_| None, true));
    assert_eq!(fresh["autoEffort"]["enabled"], false);
    assert_eq!(fresh["autoEffortBase"], "high");

    config
        .update_agent(|doc| {
            doc.insert("modules".into(), json!({ "autoEffort": { "enabled": true } }));
            doc.insert("autoEffortBase".into(), json!("medium"));
            Ok(())
        })
        .await
        .unwrap();
    let enabled = modules.settings().await;
    assert!(builtin_feature_active(&config.agent(), "autoEffort", &|_| None, true));
    assert_eq!(enabled["autoEffort"]["enabled"], true);
    assert_eq!(enabled["autoEffortBase"], "medium");
    cancel.cancel();
}

fn acp_agents_active(config: &Config) -> bool {
    builtin_feature_active(&config.agent(), "acpAgents", &|_: &str| None, false)
}

/// The ACP agents run the user's own CLI: a profile that never turned them on in Providers has them off and refuses their
/// install; turned on, they are a feature the user added, and turned off they stay off whatever the profile shows.
#[tokio::test]
async fn the_acp_agents_are_off_until_turned_on_in_providers_and_stay_off_once_turned_off() {
    let dir = tempfile::tempdir().unwrap();
    let (modules, _, _, config, cancel) = service(&dir, Some(&json!({ "presets": [] })), plain_external(), Arc::new(|_| None)).await;
    assert!(!acp_agents_active(&config));
    assert_eq!(modules.install_builtin_feature("acpAgents", None).await.unwrap_err().to_string(), ACP_AGENTS_OFF);

    modules.set_builtin_tool_enabled("acpAgents", true).await.unwrap();
    assert!(acp_agents_active(&config));
    for id in ["git", "memory", "office"] {
        assert!(value::builtin_installed(&config.agent(), id), "{id} stays as the profile held it");
    }
    modules.install_builtin_feature("acpAgents", None).await.unwrap();

    modules.set_builtin_tool_enabled("acpAgents", false).await.unwrap();
    assert!(!acp_agents_active(&config));
    let providers = vec!["acp-antigravity-cli".to_owned()];
    assert!(!carry_acp_agents(&config, &providers, async { true }).await.unwrap());
    assert!(!acp_agents_active(&config));
    cancel.cancel();
}

/// A profile from when the ACP agents ran unless switched off keeps them on where it used them: a route on one (a
/// preset, a role's), the switch turned on, or a use the agents kept. With none of them, or switched off, they are off
/// and nothing is written.
#[tokio::test]
async fn a_profile_keeps_the_acp_agents_on_only_where_it_used_them_while_they_ran_unasked() {
    let providers = vec!["acp-antigravity".to_owned(), "acp-antigravity-cli".to_owned()];
    let presets = json!([{ "id": "main", "name": "main", "provider": "acp-antigravity-cli", "model": "gemini-3-pro" }]);
    let cases = [
        ("a preset on an agent", json!({ "presets": presets, "default": "main" }), false, true),
        (
            "a role's route on an agent",
            json!({ "agents": { "worker": { "provider": "acp-antigravity", "model": "default" } }, "builtins": { "tidy": { "installed": true } } }),
            false,
            true,
        ),
        ("switched on", json!({ "modules": { "acpAgents": { "enabled": true } } }), false, true),
        ("a use the agents kept", json!({ "presets": [] }), true, true),
        ("no use", json!({ "presets": [{ "id": "main", "name": "main", "provider": "openai", "model": "gpt-5" }] }), false, false),
        ("switched off", json!({ "modules": { "acpAgents": { "enabled": false } }, "presets": presets }), true, false),
    ];
    for (case, stored, used, kept) in cases {
        let dir = tempfile::tempdir().unwrap();
        let (_, _, _, config, cancel) = service(&dir, Some(&stored), plain_external(), Arc::new(|_| None)).await;
        let before = config.agent();
        assert_eq!(carry_acp_agents(&config, &providers, async move { used }).await.unwrap(), kept, "{case}");
        assert_eq!(acp_agents_active(&config), kept, "{case}");
        let after = config.agent();
        if !kept {
            assert_eq!(after, before, "{case}: nothing is written");
        }
        for id in ["git", "memory", "office", "tidy"] {
            assert_eq!(value::builtin_installed(&after, id), value::builtin_installed(&before, id), "{case}: {id}");
        }
        cancel.cancel();
    }
}

#[tokio::test]
async fn enabling_git_without_local_git_saves_preference_and_reports_availability_reason() {
    let dir = tempfile::tempdir().unwrap();
    let stored = json!({
        "presets": [],
        "builtins": { "git": { "installed": true } },
        "modules": { "git": { "enabled": false } },
    });
    let no_git = External { git_available: Some(false), ..plain_external() };
    let (modules, _, _, config, cancel) = service(&dir, Some(&stored), no_git.clone(), Arc::new(|_| None)).await;

    // On a gh-only machine (no local git executable), enabling saves the preference so GitHub stays usable,
    // while reporting local Git availability, code, and reason separately.
    let on = modules.set_builtin_tool_enabled("git", true).await.unwrap();
    let typed_on: mixdog_protocol::GitModule = serde_json::from_value(on["git"].clone()).unwrap();
    assert!(typed_on.enabled && typed_on.installed && !typed_on.local_git_available);
    assert_eq!(typed_on.local_git_unavailable_code, Some(mixdog_protocol::LocalGitUnavailableCode::NotFound));
    assert_eq!(typed_on.local_git_unavailable_reason.as_deref(), Some(GIT_UNAVAILABLE));
    assert_eq!(config.agent()["modules"]["git"]["enabled"], true);
    assert!(builtin_feature_active(&config.agent(), "git", &|_| None, true));

    let off = modules.set_builtin_tool_enabled("git", false).await.unwrap();
    assert_eq!(off["git"]["enabled"], false);
    assert_eq!(config.agent()["modules"]["git"]["enabled"], false);

    let installed = modules.install_builtin_feature("git", None).await.unwrap();
    assert_eq!(installed["git"]["installed"], true);
    assert_eq!(installed["git"]["enabled"], true);
    assert_eq!(installed["git"]["localGitAvailable"], false);
    assert_eq!(installed["git"]["localGitUnavailableCode"], "notFound");
    assert_eq!(installed["git"]["localGitUnavailableReason"], GIT_UNAVAILABLE);
    cancel.cancel();

    // Explicit MIXDOG_FEATURE_GIT=1 forces local git available with no unavailable reason.
    let dir2 = tempfile::tempdir().unwrap();
    let env: FeatureEnv = Arc::new(|name| (name == "MIXDOG_FEATURE_GIT").then(|| "1".to_owned()));
    let (modules2, _, _, _, cancel2) = service(&dir2, Some(&stored), no_git.clone(), env).await;
    let forced = modules2.set_builtin_tool_enabled("git", true).await.unwrap();
    let typed_forced: mixdog_protocol::GitModule = serde_json::from_value(forced["git"].clone()).unwrap();
    assert!(typed_forced.enabled && typed_forced.local_git_available);
    assert_eq!(typed_forced.local_git_unavailable_code, None);
    assert_eq!(typed_forced.local_git_unavailable_reason, None);
    cancel2.cancel();

    // Explicit MIXDOG_FEATURE_GIT=0 keeps enabled false and explains the env override.
    let dir3 = tempfile::tempdir().unwrap();
    let env_off: FeatureEnv = Arc::new(|name| (name == "MIXDOG_FEATURE_GIT").then(|| "0".to_owned()));
    let (modules3, _, _, _, cancel3) = service(&dir3, Some(&stored), no_git, env_off).await;
    let blocked = modules3.set_builtin_tool_enabled("git", true).await.unwrap();
    let typed_blocked: mixdog_protocol::GitModule = serde_json::from_value(blocked["git"].clone()).unwrap();
    assert!(!typed_blocked.enabled && !typed_blocked.local_git_available);
    assert_eq!(typed_blocked.local_git_unavailable_code, Some(mixdog_protocol::LocalGitUnavailableCode::EnvDisabled));
    assert!(typed_blocked.local_git_unavailable_reason.as_deref().unwrap().contains("MIXDOG_FEATURE_GIT"));
    cancel3.cancel();
}

/// A look for Git that did not run (its lane full or stopping) is said to be unchecked, never a Git that is not installed.
#[test]
fn a_git_look_that_did_not_run_is_unchecked_not_missing() {
    let doc = json!({ "builtins": { "git": { "installed": true } }, "modules": { "git": { "enabled": true } } });
    let unread = External { git_available: None, ..plain_external() };
    let settings = value::tool_module_settings(doc.as_object().unwrap(), &unread, &|_: &str| None);
    let typed: mixdog_protocol::GitModule = serde_json::from_value(settings["git"].clone()).unwrap();
    assert!(!typed.local_git_available);
    assert_eq!(typed.local_git_checked, Some(false));
    assert_eq!(typed.local_git_unavailable_code, None);
    assert_eq!(typed.local_git_unavailable_reason.as_deref(), Some(GIT_UNCHECKED));

    // A look that ran says nothing of it: a missing Git keeps its code.
    let missing = value::tool_module_settings(doc.as_object().unwrap(), &External { git_available: Some(false), ..plain_external() }, &|_: &str| None);
    assert!(missing["git"].get("localGitChecked").is_none());
    assert_eq!(missing["git"]["localGitUnavailableCode"], "notFound");

    // The v1.5.7 typed client (`mixdog-protocol` `GitModule` and its two-code enum) reads the new output of every case.
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    #[allow(dead_code, reason = "only whether it deserializes matters")]
    enum CodeV157 {
        NotFound,
        EnvDisabled,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    #[allow(dead_code, reason = "only whether it deserializes matters")]
    struct GitModuleV157 {
        enabled: bool,
        installed: bool,
        local_git_available: bool,
        #[serde(default)]
        local_git_unavailable_code: Option<CodeV157>,
        #[serde(default)]
        local_git_unavailable_reason: Option<String>,
    }
    let env_off = |name: &str| (name == "MIXDOG_FEATURE_GIT").then(|| "0".to_owned());
    for git in [settings["git"].clone(), missing["git"].clone(), value::tool_module_settings(doc.as_object().unwrap(), &unread, &env_off)["git"].clone()] {
        let old: GitModuleV157 = serde_json::from_value(git.clone()).unwrap_or_else(|error| panic!("{git}: {error}"));
        assert!(!old.local_git_available);
    }
}
