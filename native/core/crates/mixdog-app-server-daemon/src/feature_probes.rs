use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use async_trait::async_trait;
use mixdog_core::run_host::workflow_surface::FeatureFacts;
use mixdog_core::run_host::workflow_surface::FeatureProbes;
use mixdog_core_session::session::thread_switches::SurfaceFailure;
use mixdog_rt::InteractiveIo;
use mixdog_scm::git_launch::git_on_path;

use crate::compose_domains::EnvReader;
use crate::compose_mcp::BridgeFeatures;

const GIT_PRESENCE_TTL_MS: i64 = 30_000;

pub struct HostFeatureProbes {
    bridges: Arc<dyn BridgeFeatures>,
    lane: InteractiveIo,
    env: EnvReader,
    clock: Arc<dyn mixdog_agent::env::Clock>,
    /// `{ pathValue, at, present }` of the last walk.
    git: Mutex<Option<(String, i64, bool)>>,
}

impl HostFeatureProbes {
    pub fn new(bridges: Arc<dyn BridgeFeatures>, lane: InteractiveIo, env: EnvReader, clock: Arc<dyn mixdog_agent::env::Clock>) -> Self {
        Self { bridges, lane, env, clock, git: Mutex::new(None) }
    }

    fn remembered(&self, path: &str) -> Option<bool> {
        let now = self.clock.now_ms();
        let memo = self.git.lock().unwrap_or_else(PoisonError::into_inner);
        memo.as_ref().filter(|(key, at, _)| key == path && now - at < GIT_PRESENCE_TTL_MS).map(|(_, _, present)| *present)
    }
}

#[async_trait]
impl FeatureProbes for HostFeatureProbes {
    async fn read(&self) -> Result<FeatureFacts, SurfaceFailure> {
        let path = (self.env)("PATH").unwrap_or_default();
        let git = match self.remembered(&path) {
            Some(present) => present,
            None => {
                let env = HashMap::from([("PATH".to_owned(), path.clone())]);
                let present = mixdog_core_base::support::on_lane_wait(self.lane, &mixdog_rt::CancellationToken::new(), move |_| git_on_path(Some(&env)))
                    .await
                    .map_err(|error| SurfaceFailure(format!("looking for git on PATH: {error}")))?;
                *self.git.lock().unwrap_or_else(PoisonError::into_inner) = Some((path, self.clock.now_ms(), present));
                present
            }
        };
        // A feature whose tool this core did not register (`computer` with no helper) is not up. The tool-deny gate still lets a
        // `MIXDOG_FEATURE_*` override outrank this fact, which allows a tool that does not exist.
        // Where the computer helper is, looked for now: a helper placed or removed since the last listing counts at this one.
        self.bridges.refresh().await;
        let up = |feature: &str| self.bridges.present(feature) && self.bridges.registered(feature);
        Ok(FeatureFacts { browser: up("browser"), computer: up("computer"), terminal: up("terminal"), visualize: up("visualize"), git })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mixdog_app_protocol::v2::thread::ToolProfile;
    use mixdog_core::run_host::workflow_surface::denials::feature_disallowed_tools;
    use mixdog_core_api::CallContext;
    use mixdog_core_api::CoreRequest;
    use mixdog_core_api::Reply;
    use mixdog_core_api::ThreadDirectory;
    use mixdog_core_api::ids::{ConnectionId, Method, OpId, ThreadId};
    use mixdog_core_api::mock::MockStatePublisher;
    use mixdog_core_config::config::{Config, ConfigLanes};
    use mixdog_core_config::tool_modules::{EffortJudgeState, External, GIT_UNAVAILABLE, ToolModules, ToolModulesHost};
    use mixdog_core_session::session::{NewThreadTools, SessionDirectory, testing::Rig};
    use mixdog_rt::CancellationToken;
    use mixdog_store::schema::record::Header;
    use serde_json::{Value, json};
    use tokio::sync::watch;

    struct NoBridges;

    #[async_trait]
    impl BridgeFeatures for NoBridges {
        fn present(&self, _: &str) -> bool {
            false
        }
    }

    struct Epoch;

    impl mixdog_agent::env::Clock for Epoch {
        fn now_ms(&self) -> i64 {
            0
        }
    }

    /// The probes of a process whose PATH is `path`.
    fn probes_over(path: String) -> HostFeatureProbes {
        let env: EnvReader = Arc::new(move |name| (name == "PATH").then(|| path.clone()));
        HostFeatureProbes::new(Arc::new(NoBridges), mixdog_rt::testing::tokens().interactive_io, env, Arc::new(Epoch))
    }

    struct GitHost {
        git_available: bool,
        tick: watch::Sender<u64>,
    }

    #[async_trait]
    impl ToolModulesHost for GitHost {
        async fn external(&self) -> External {
            External {
                embedding_info: json!({}),
                onnx_supported: true,
                git_available: self.git_available,
                local_provider: Value::Null,
                installation_command_error: None,
                effort_judge: EffortJudgeState { available: false, installing: false, ready: false, last_error: json!(""), info: json!({}) },
            }
        }
        fn changes(&self) -> watch::Receiver<u64> {
            self.tick.subscribe()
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

    async fn modules_with(dir: &std::path::Path, git_available: bool, cancel: &CancellationToken) -> (Arc<ToolModules>, Config) {
        let tokens = mixdog_rt::testing::tokens();
        let publisher = Arc::new(MockStatePublisher::default());
        let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
        let (config, _) = Config::open(dir.join("config.json"), publisher.clone(), lanes).await.unwrap();
        let host = Arc::new(GitHost { git_available, tick: watch::channel(0).0 });
        (ToolModules::with_env(config.clone(), host, publisher, cancel.clone(), Arc::new(|_| None)), config)
    }

    #[cfg(windows)]
    struct RestoreEnv {
        key: &'static str,
        previous: Option<std::ffi::OsString>,
    }

    #[cfg(windows)]
    impl RestoreEnv {
        fn set(key: &'static str, value: &str) -> Self {
            let previous = std::env::var_os(key);
            // SAFETY: restored on drop; test serializes PATHEXT mutation.
            unsafe { std::env::set_var(key, value) };
            Self { key, previous }
        }
    }

    #[cfg(windows)]
    impl Drop for RestoreEnv {
        fn drop(&mut self) {
            // SAFETY: restores the variable captured when the guard was created.
            match &self.previous {
                Some(prev) => unsafe { std::env::set_var(self.key, prev) },
                None => unsafe { std::env::remove_var(self.key) },
            }
        }
    }

    /// With `.EXE` absent from `PATHEXT` and Git installed, `Scm::git_cli_status`, `ToolModules`, and `HostFeatureProbes`
    /// all agree that Git is available while `command::which` stays unchanged.
    #[cfg(windows)]
    #[tokio::test]
    async fn git_presence_agrees_across_panel_value_and_tool_gate_without_exe_in_pathext() {
        let _restore_pathext = RestoreEnv::set("PATHEXT", ".PY;.JS");
        assert!(mixdog_core_api::domain::command::which("git", None, None).is_none(), "shared which must stay unchanged");

        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let pm = Arc::new(mixdog_spawn::LocalProcessManager::new(tokens.spawn_io, mixdog_spawn::ProcessConfig::default()));
        let scm = mixdog_scm::engine::Scm::new(pm, tokens.maintenance_io, dir.path().join("scm-scratch"));
        let cancel = CancellationToken::new();

        let cli = scm.git_cli_status(&cancel, true).await.unwrap();
        assert_eq!(cli["installed"], true, "panel Git CLI row finds git even without .EXE in PATHEXT");

        // `ServicesToolModulesHost::external` answers with this lookup over the process PATH.
        let (modules, config) = modules_with(dir.path(), git_on_path(None), &cancel).await;
        let settings = modules.set_builtin_tool_enabled("git", true).await.unwrap();
        assert_eq!(settings["git"]["enabled"], true);
        assert_eq!(settings["git"]["installed"], true);
        assert_eq!(settings["git"]["localGitAvailable"], true);
        assert!(settings["git"].get("localGitUnavailableReason").is_none());

        let facts = probes_over(std::env::var("PATH").unwrap()).read().await.unwrap();
        assert!(facts.git);
        let denied = feature_disallowed_tools(&config.agent(), &facts, &|_| None, ToolProfile::Interactive);
        assert!(!denied.iter().any(|t| t == "git"), "local git tool must be offered: {denied:?}");
        assert!(!denied.iter().any(|t| t == "github"), "github tool must be offered: {denied:?}");
        cancel.cancel();
    }

    /// On a gh-only machine (no local git executable), enabling Git & GitHub saves the preference, offers `github`,
    /// denies `git`, and reports the missing-git reason separately in `toolModules.git`.
    #[tokio::test]
    async fn gh_only_machine_saves_preference_offers_github_and_reports_missing_git_reason() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancellationToken::new();
        let (modules, config) = modules_with(dir.path(), false, &cancel).await;
        modules.set_builtin_tool_enabled("git", false).await.unwrap();
        let settings = modules.set_builtin_tool_enabled("git", true).await.unwrap();
        assert_eq!(settings["git"]["enabled"], true);
        assert_eq!(settings["git"]["installed"], true);
        assert_eq!(settings["git"]["localGitAvailable"], false);
        assert_eq!(settings["git"]["localGitUnavailableCode"], "notFound");
        assert_eq!(settings["git"]["localGitUnavailableReason"], GIT_UNAVAILABLE);
        assert_eq!(config.agent()["modules"]["git"]["enabled"], true);

        let no_git = tempfile::tempdir().unwrap();
        let facts = probes_over(no_git.path().to_string_lossy().into_owned()).read().await.unwrap();
        assert!(!facts.git);
        let denied = feature_disallowed_tools(&config.agent(), &facts, &|_| None, ToolProfile::Interactive);
        assert!(denied.iter().any(|t| t == "git"), "local git tool must stay denied without git CLI: {denied:?}");
        assert!(!denied.iter().any(|t| t == "github"), "github tool must be offered on a gh-only machine: {denied:?}");
        cancel.cancel();
    }

    struct ProbeSeedTools {
        config: Config,
        probes: Arc<HostFeatureProbes>,
    }

    #[async_trait]
    impl NewThreadTools for ProbeSeedTools {
        async fn seed(&self, _: &ThreadId, header: &Header) -> Result<Header, String> {
            let facts = self.probes.read().await.map_err(String::from)?;
            let denied = feature_disallowed_tools(&self.config.agent(), &facts, &|_| None, ToolProfile::Interactive);
            let pool = ["read", "edit", "shell", "git", "github"];
            let kept: Vec<Value> = pool.iter().filter(|name| !denied.iter().any(|d| d == **name)).map(|name| json!({ "name": name })).collect();
            let mut next = header.clone();
            next.insert("tools".into(), Value::Array(kept));
            next.insert("disallowedTools".into(), json!(denied));
            Ok(next)
        }
        async fn seed_agent(&self, thread: &ThreadId, header: &Header) -> Result<Header, String> {
            self.seed(thread, header).await
        }
        async fn seed_imported(&self, thread: &ThreadId, header: &Header) -> Result<Header, String> {
            self.seed(thread, header).await
        }
        async fn seed_control(&self, thread: &ThreadId, header: &Header) -> Result<Header, String> {
            self.seed(thread, header).await
        }
    }

    /// A new conversation's tool gate answers from the file PATH holds and never starts it: this `git` cannot run, so only a
    /// gate that does not start it offers the `git` tool, and `thread/start` waits on no child.
    #[tokio::test]
    #[allow(clippy::disallowed_methods, reason = "test setup: places the file on the test PATH")]
    async fn thread_start_finds_git_on_path_without_starting_it() {
        let dir = tempfile::tempdir().unwrap();
        let bin = dir.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        std::fs::write(bin.join(if cfg!(windows) { "git.exe" } else { "git" }), b"not a program").unwrap();
        let cancel = CancellationToken::new();
        let (modules, config) = modules_with(dir.path(), true, &cancel).await;

        let probes = Arc::new(probes_over(bin.to_string_lossy().into_owned()));
        let rig = Rig::new();
        let mut deps = rig.deps_parts(rig.store.clone());
        deps.new_tools = Arc::new(ProbeSeedTools { config: config.clone(), probes });
        let directory = SessionDirectory::new(Arc::new(deps));

        for (op, git_on) in [("op-git-on", true), ("op-git-off", false)] {
            modules.set_builtin_tool_enabled("git", git_on).await.unwrap();
            let req = CoreRequest {
                method: Method("thread/start"),
                params: json!({ "opId": op, "kind": "task", "projectPath": dir.path() }),
                op: Some(OpId::from(op)),
                ctx: CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, tokio_util::sync::CancellationToken::new()),
            };
            let reply = directory.request(req).await.expect("thread/start");
            let Reply::Subscribe(subscribe) = reply else { panic!("expected Reply::Subscribe") };
            let thread_id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
            let header = directory.stored_header(&thread_id).await.expect("stored header");
            let tools: Vec<&str> = header["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
            assert_eq!(tools.contains(&"git"), git_on, "local git follows the switch once git is on PATH (git_on={git_on}): {tools:?}");
            for kept in ["read", "edit", "shell"] {
                assert!(tools.contains(&kept), "tool {kept} must remain intact (git_on={git_on}): {tools:?}");
            }
            assert_eq!(tools.contains(&"github"), git_on, "github follows the Git & GitHub switch (git_on={git_on}): {tools:?}");
        }
        cancel.cancel();
    }
}
