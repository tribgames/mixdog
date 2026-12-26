use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_ports::ports::setup_actions::{CallerScope, SetupCallers};
use mixdog_core_session::session::SessionDirectory;
use mixdog_core_session::session::agent_registry::{AgentRegistry, LiveSessions};
use mixdog_core_session::session::worktree::worktree_host::{JobCwd, LeadActivity, LiveSession, Undo};
use mixdog_core_session::session::worktree::worktree_host_impl::{HostRuntime, WorkspaceContext};
use mixdog_rt::{CancellationToken, DurabilityIo};
use mixdog_scm::error::ScmFailure;
use mixdog_tools::exec::shell_control::ShellControl;
use serde_json::{Map, Value};

fn port(error: impl std::fmt::Debug) -> ScmFailure {
    ScmFailure::git(format!("{error:?}"))
}

pub struct LiveHostRuntime {
    pub directory: Arc<SessionDirectory>,
    pub shells: Arc<ShellControl>,
    pub registry: Arc<AgentRegistry>,
    /// `SessionSetupCallers`: provenance (`scheduleCallerScope`), whose unattended-run lookup is
    /// `HeldHome::run_of` -> `UnattendedRunRegistry::named_run_of` -> `run_stamp_of`.
    pub callers: Arc<dyn SetupCallers>,
    /// `TurnPath::reuses` (run-host-22) and the observed-file store (`ReadState`, wp-tools-fs-1).
    pub reuses: Arc<mixdog_core::run_host::result_reuse::LiveReuses>,
    pub read_state: Arc<mixdog_tools::fs::read_state::ReadState>,
    /// `resolve_project_id` and the `.mixdog/project.id` write run on this lane.
    pub durability: DurabilityIo,
    /// wp-session-23: `PromptReroot::new(directory.clone(), threads.clone())` with the `SessionThreads` the `SessionWorkspaceHost` is given.
    pub prompt_reroot: mixdog_core_session::session::worktree::PromptReroot,
    /// The one `UserCwd` of `SessionDeps.user_cwd` (`write_last_cwd`).
    pub user_cwd: mixdog_core_session::session::UserCwd,
    /// The AGENT job table of `mixdog_agent::agent_tool::assemble(AgentParts{..})` (`assembled.board`), not the exec/shell board `SessionDeletion` takes.
    pub board: mixdog_agent::agent_tool::board::JobBoard,
    /// wu-scm-10: the stored sessions that still hold a workspace, over the `StoreThreads` of `SessionDeps.store`.
    pub stored: mixdog_core_session::session::worktree::worktree_consumers::StoredConsumers,
    /// `CoreMemoryContext::new(durability_io, data_dir, MIXDOG_BOOT_CORE_MEMORY off-switch)`, loaded as `session_core_memory` decides.
    pub core_memory: mixdog_services::memory::core::context::CoreMemoryContext,
    pub config: mixdog_core_config::config::Config,
    /// The prompt composition of ComposedPrompt (surface_host): the SAME lane tokens, probes, observations and host facts.
    pub prompt_io: mixdog_core_api::domain::tool::ToolIo,
    pub probes: Arc<mixdog_core::run_host::prewarm::StartupProbes>,
    pub observed: Arc<mixdog_core_prompt::prompt::probes::StartupObservations>,
    pub facts: Arc<mixdog_core::run_host::prewarm::PromptFacts>,
    /// promptConfigSlice(getConfig()).instructionFiles: the in-memory setting (null when unset).
    pub instruction_files: Arc<dyn Fn() -> Value + Send + Sync>,
    /// The settings gates as they stand (`LeadSurfaceHost`'s own reader): the startup Git facts follow the Git feature's state,
    /// whatever the header has staged so far.
    pub feature_denied: Arc<dyn mixdog_core::run_host::surface_host::FeatureDenied>,
    pub terminals: Arc<mixdog_spawn::TerminalTabs>,
}

/// `activity-guards.mjs:14-17`.
const ACTIVE_STAGES: [&str; 6] = ["connecting", "requesting", "streaming", "tool_running", "running", "cancelling"];

fn memory_agent_id(id: &str, header: &Map<String, Value>) -> String {
    let mut record = header.clone();
    record.insert("id".to_owned(), Value::String(id.to_owned()));
    let owner_agent = text(header, "ownerAgentId").filter(|a| !a.trim().is_empty()).or_else(|| text(header, "agent").filter(|a| a != "lead"));
    if let Some(agent) = owner_agent {
        record.insert("ownerAgentId".to_owned(), Value::String(agent));
    }
    mixdog_core_run::run_host::route_chain::resolve_session_mode(&Value::Object(record)).1
}

/// Whether a workspace refresh composes the startup Git facts: the Git feature as the settings gates read now, never the
/// `featureDeniedTools` the header staged (absent before the first turn, and naming `git` in a header written before 1.5.6).
async fn git_context_of(gates: &dyn mixdog_core::run_host::surface_host::FeatureDenied, header: &Map<String, Value>) -> Result<bool, ScmFailure> {
    let snap = gates.snapshot(Some(header)).await.map_err(ScmFailure::git)?;
    Ok(mixdog_core::run_host::workflow_surface::denials::git_feature_on(&snap.feature_only))
}

fn text(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

impl LiveHostRuntime {
    /// `positiveInt` of the session header's `clientHostPid`.
    fn client_host_pid(&self, id: &str) -> Option<u64> {
        mixdog_agent::agent_tool::scope::positive_int(
            self.directory.handle(&ThreadId::from(id)).map(|h| h.header_snapshot()).as_deref().and_then(|header| header.get("clientHostPid")),
        )
    }

    /// Node `agentStatusState`: `rt.session?.clientHostPid || process.pid`.
    fn scope_of(&self, id: &str) -> mixdog_agent::agent_tool::scope::Scope {
        mixdog_agent::agent_tool::scope::Scope {
            caller_session_id: Some(id.to_owned()),
            host_pid: Some(self.client_host_pid(id).unwrap_or_else(|| u64::from(std::process::id()))),
        }
    }

    fn header_text(&self, id: &str, key: &str) -> Option<String> {
        let handle = self.directory.handle(&ThreadId::from(id))?;
        handle.header_snapshot().get(key).and_then(Value::as_str).map(str::to_owned)
    }
}

#[async_trait]
impl HostRuntime for LiveHostRuntime {
    /// A loaded Lead session: provenance Human, and no unattended run owns it.
    async fn is_lead(&self, id: &str) -> bool {
        let thread = ThreadId::from(id);
        self.directory.handle(&thread).is_some() && matches!(self.callers.scope(&thread).await, CallerScope::Human)
    }

    /// `worktreeCallerScope(..).attended`: kind human or agent, and not an unattended run.
    async fn attended(&self, id: &str) -> bool {
        matches!(self.callers.scope(&ThreadId::from(id)).await, CallerScope::Human | CallerScope::Agent { unattended: false, .. })
    }

    /// The runtime cwd is the header's `cwd` (`assemble.rs cwd_of`).
    fn runtime_cwd(&self, id: &str) -> String {
        self.header_text(id, "cwd").unwrap_or_default()
    }

    /// Node `applyResolvedCwd`: `writeLastSessionCwd(cwd, session.clientHostPid)`, then `moveLeadRow` (`update_lead_worker_cwd`, which cannot throw; Node swallows its
    /// throws). The header `cwd` is `SessionWorkspaceHost::save`'s; the `CwdChanged` hook, the MCP reconcile and the code-graph prewarm follow the apply on the session's actor
    /// (`Ctl::CwdApplied`). NOT here (no Rust call yet, run-host): the folder-exists check.
    async fn set_runtime_cwd(&self, id: &str, cwd: &str) -> Result<(), ScmFailure> {
        let pid = self.client_host_pid(id).map(|p| p.to_string());
        self.user_cwd.write_last_cwd(cwd, pid.as_deref()).await;
        self.registry.update_lead_worker_cwd(id, cwd).await;
        Ok(())
    }

    /// Pure read of the loaded session's header (wp-prompt-presented-1); `apply` has already required the header, so the empty default is unreachable there.
    async fn presented_workspace(&self, id: &str) -> Value {
        let header = self.directory.handle(&ThreadId::from(id)).map(|handle| handle.header_snapshot());
        mixdog_core::run_host::prompt_session::presented_workspace_of(&header.unwrap_or_default())
    }

    /// Typed (run-host-30, user decision): a dropped lane job is `Err`, never an empty context.
    async fn workspace_context(&self, id: &str, cwd: &str) -> Result<WorkspaceContext, ScmFailure> {
        // Node `refreshWorkspacePrompt` (transitions.mjs:71-74): a new checkout drops the observed-file snapshots and the read/scoped result caches of the session
        // before the prompt slices are composed.
        self.reuses.clear_session(id);
        self.read_state.forget_session(id);
        let header = self.directory.handle(&ThreadId::from(id)).map(|handle| handle.header_snapshot()).unwrap_or_default();
        let owner_is_agent = mixdog_store::agent_mode::is_agent_owner(&header);
        // Node `getMemoryAgentId()` = `resolveSessionMode({ session, sessionId, profile }).agentId`: the reserved id, then the owning agent; a Lead created with a
        // `homeAgent` profile keeps that agent in its header `agent` (never the `lead` default), which is the profile's seat in the resolver.
        let memory_agent_id = memory_agent_id(id, &header);
        // Node `refreshWorkspacePrompt` -> `buildWorkspacePromptContext(session, cwd, { instructionFilesMode })` (workspace/transitions.mjs:78, session-prompt-composition.mjs:95).
        // `prewarmGitStartupProbes([cwd])` is `prewarm::compose`'s probe-and-compose-again step: the composition asks for what it lacks, it is probed, and it is assembled once more.
        let tool_free_role = owner_is_agent && header.get("schemaAllowedTools").and_then(Value::as_array).is_some_and(Vec::is_empty);
        let git_context = git_context_of(self.feature_denied.as_ref(), &header).await?;
        let skip_instruction_files = header.get("skipInstructionFiles") == Some(&Value::Bool(true));
        let agent_mode = mixdog_store::agent_mode::session_mode_of(&header) == "agent";
        let (session_id, cwd_owned, mode) = (id.to_owned(), cwd.to_owned(), (self.instruction_files)());
        let facts = mixdog_core::run_host::prompt_session::WorkspaceFacts {
            session_id: "",
            owner_is_agent,
            tool_free_role,
            git_context,
            skip_instruction_files,
            agent_mode,
        };
        let wants = mixdog_core::run_host::prompt_session::workspace_prompt_wants(
            &mixdog_core::run_host::prompt_session::WorkspaceFacts { session_id: &session_id, ..facts },
            &cwd_owned,
            Some(&mode),
        );
        let job = mixdog_core::run_host::prewarm::ComposeJob {
            wants,
            reads: Arc::new(|_: mixdog_core::run_host::prompt_session::PromptPaths<'_>| {}),
            assemble: Arc::new(
                move |_: mixdog_core::run_host::prompt_session::PromptPaths<'_>, sources: &mixdog_core_prompt::prompt::real_sources::RealSources<'_>| {
                    let facts = mixdog_core::run_host::prompt_session::WorkspaceFacts { session_id: &session_id, ..facts };
                    mixdog_core::run_host::prompt_session::workspace_prompt_context(&facts, &cwd_owned, Some(&mode), sources)
                },
            ),
        };
        let cancel = mixdog_agent::compact::blob_reads::turn_cancel();
        let prompt = mixdog_core::run_host::prewarm::compose(&self.prompt_io, &self.probes, &self.observed, self.facts.clone(), &cancel, job)
            .await
            .map_err(ScmFailure::git)?;
        let core_memory_context =
            mixdog_core::run_host::prompt_rebuild::session_core_memory(&self.core_memory, &header, cwd, &memory_agent_id, tool_free_role).await;
        Ok(WorkspaceContext {
            environment_context: prompt.environment_context,
            core_memory_context,
            instruction_files_context: prompt.instruction_files_context,
        })
    }

    /// `PromptReroot` (wp-session-23): the in-place reroot with undo, over the directory and the `SessionThreads` the workspace host takes.
    async fn reroot_prompt(&self, id: &str, cwd: &str, context: &WorkspaceContext) -> Result<Undo, ScmFailure> {
        self.prompt_reroot.reroot(id, cwd, context).await
    }

    /// `assertLeadIdle`'s reads (`activity-guards.mjs:50-82`): the turn, the Lead's busy workers
    /// (owner or parent is the Lead), its running jobs, and the shells owned by the Lead, its indexed
    /// workers and its live agent workers.
    async fn activity(&self, id: &str) -> LeadActivity {
        // `session_entries` rows are session records (id, agent, cwd, ownerSessionId, parentSessionId, closed): they
        // carry no `status`/`stage`, so they give the Lead's worker sessions but not which are busy.
        let workers: Vec<Map<String, Value>> = self
            .registry
            .session_entries(false, &Default::default())
            .await
            .into_iter()
            .map(|(_, row)| std::sync::Arc::unwrap_or_clone(row))
            .filter(|row| text(row, "ownerSessionId").as_deref() == Some(id) || text(row, "parentSessionId").as_deref() == Some(id))
            .collect();
        let scope = self.scope_of(id);
        let mut owners: Vec<String> = vec![id.to_owned()];
        owners.extend(workers.iter().filter_map(|row| text(row, "id")));
        for live in self.live_sessions() {
            if live.id != id && !live.closed && (live.owner_session_id.as_deref() == Some(id) || live.parent_session_id.as_deref() == Some(id)) {
                owners.push(live.id);
            }
        }
        owners.sort();
        owners.dedup();
        LeadActivity {
            turn_running: LiveSessions::running(&*self.directory, id),
            // Worker rows that cannot be read are not "no busy worker": the Lead counts as busy, and no transition starts.
            busy_workers: self.registry.busy_worker_count(&scope).await.unwrap_or_else(|error| {
                tracing::warn!("[agent] the worker rows could not be read; the Lead counts as busy: {error}");
                1
            }), // wp-agent-11 (STAGED), 697-case golden
            busy_jobs: self.board.busy_count(&scope, &|worker: &str| self.client_host_pid(worker)), // wp-agent-11, 67-op golden; `running_count(id)` is the same count with no process
            shell_jobs: self.shell_job_count(&owners).await,
        }
    }

    /// Node `listLiveSessions()`; `active` is `isSessionActive`: a running turn, or a runtime stage in
    /// `ACTIVE_STAGES`.
    fn live_sessions(&self) -> Vec<LiveSession> {
        LiveSessions::loaded(&*self.directory)
            .into_iter()
            .filter_map(|id| {
                let header = LiveSessions::header(&*self.directory, &id)?;
                let stage = LiveSessions::runtime_stage(&*self.directory, &id).unwrap_or_default().to_lowercase();
                Some(LiveSession {
                    cwd: text(&header, "cwd"),
                    active: LiveSessions::running(&*self.directory, &id) || ACTIVE_STAGES.contains(&stage.as_str()),
                    closed: header.get("closed") == Some(&Value::Bool(true)),
                    owner_closed: mixdog_core_session::session::worktree::worktree_consumers::owner_closed(&header),
                    owner_session_id: text(&header, "ownerSessionId"),
                    parent_session_id: text(&header, "parentSessionId"),
                    owner: text(&header, "owner"),
                    id,
                })
            })
            .collect()
    }

    /// wu-scm-10 (STAGED): fails closed with Node's "Cannot inspect session <id>; no workspace was removed." (the trait method returns `Result`).
    async fn stored_consumers(&self) -> Result<Vec<LiveSession>, ScmFailure> {
        self.stored.list().await
    }

    async fn running_jobs(&self) -> Vec<JobCwd> {
        self.shells.tasks().host_state().jobs.iter().map(|row| JobCwd { cwd: row.cwd.clone(), terminal: false }).collect()
    }

    async fn terminal_folders(&self) -> Vec<String> {
        self.terminals.list_tabs().into_iter().filter(|tab| tab.running).filter_map(|tab| tab.cwd).collect()
    }

    async fn shell_job_count(&self, ids: &[String]) -> u64 {
        ids.iter().map(|id| self.shells.tasks().thread_state(id).jobs.len() as u64).sum()
    }

    /// `copyProjectIdentity` (`workspace-state.mjs:105`): nothing when the checkout's marker holds
    /// data or the Project has no id; else the id and a newline, written atomically, mode 0644.
    async fn copy_project_identity(&self, project_path: &str, worktree_path: &str) -> Result<bool, ScmFailure> {
        let target = std::path::Path::new(worktree_path).join(".mixdog").join("project.id");
        let held = target.clone();
        let present = mixdog_core_base::support::on_lane(self.durability, &CancellationToken::new(), move |_| mixdog_statefile::read_content(&held))
            .await
            .map_err(port)?
            .map_err(port)?;
        if present.is_some_and(|bytes| !mixdog_statefile::holds_no_data(&bytes)) {
            return Ok(false);
        }
        let Some(id) = mixdog_services::memory::project::resolve_project_id(self.durability, std::path::Path::new(project_path)).await.map_err(port)? else {
            return Ok(false);
        };
        if mixdog_statefile::holds_no_data(id.as_bytes()) {
            return Ok(false);
        }
        let bytes = format!("{id}\n").into_bytes();
        mixdog_core_base::support::on_lane(self.durability, &CancellationToken::new(), move |lane| {
            mixdog_statefile::write_file(lane, &target, &bytes, &mixdog_statefile::Opts { mode: 0o644, ..Default::default() })
        })
        .await
        .map_err(port)?
        .map_err(port)?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The settings gates with the Git feature on or off: off closes the `worktree` tool, as `featureDisallowedToolsFor` does.
    struct GitFeature(bool);
    #[async_trait]
    impl mixdog_core::run_host::surface_host::FeatureDenied for GitFeature {
        async fn denied(&self, _: Option<&Map<String, Value>>) -> Result<Vec<String>, String> {
            Ok(if self.0 { Vec::new() } else { vec!["worktree".to_owned()] })
        }
    }

    /// A project move refreshes the workspace prompt before the first turn has staged any gate: the startup Git facts follow
    /// the Git feature as the settings hold it, not the header's `featureDeniedTools` (absent then, naming `git` in a header
    /// written before 1.5.6, or staged before the user switched the feature back on).
    #[tokio::test]
    async fn the_startup_git_facts_follow_the_git_feature_before_any_gate_is_staged() {
        let header = |staged: Option<&[&str]>| {
            let mut header = Map::new();
            header.insert("cwd".to_owned(), Value::from("/moved"));
            if let Some(staged) = staged {
                header.insert("featureDeniedTools".to_owned(), serde_json::json!(staged));
            }
            header
        };
        for staged in [None, Some(&["git"][..]), Some(&[][..])] {
            assert!(!git_context_of(&GitFeature(false), &header(staged)).await.unwrap(), "Git off, staged {staged:?}");
        }
        assert!(git_context_of(&GitFeature(true), &header(Some(&["worktree"]))).await.unwrap(), "Git switched back on");
        assert!(git_context_of(&GitFeature(true), &header(None)).await.unwrap());
    }
}
