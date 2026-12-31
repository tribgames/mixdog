//! The prompt of an empty thread composed again from the settings as they stand: the prompt half
//! of Node's turn-start reconcile (`tool-policy/policy-stage.mjs` `stagePolicy` + `applyPolicy`):
//! BP1 rules without the denied tools, BP2's stable context (meta, workflow, skills), BP3's core
//! (instruction files, core memory) and environment, and the prompt settings record.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::compact::blob_reads::turn_cancel;
use mixdog_core_api::domain::tool::ToolIo;
use mixdog_core_config::config::harness::COMMON_PROJECT_ID;
use mixdog_core_config::workflow::WorkflowPaths;
use mixdog_core_prompt::prompt::compose::ProfileSkip;
use mixdog_core_prompt::prompt::notice::OwnedSections;
use mixdog_core_prompt::prompt::notice::held_files;
use mixdog_core_prompt::prompt::real_sources::RealSources;
use mixdog_core_prompt::prompt::real_sources::SourceWants;
use mixdog_core_session::session::UserCwd;
use mixdog_core_session::session::thread_switches::WorkflowTarget;
use mixdog_mcp::skill_catalog::SkillCatalog;
use mixdog_mcp::skills::Skill;
use mixdog_mcp::skills::SkillSource;
use mixdog_mcp::skills::build_manifest;
use mixdog_services::memory::core::context::CoreMemoryContext;
use mixdog_store::agent_mode::session_mode_of;
use mixdog_store::schema::record::Header;
use mixdog_tools::policy::SessionSurface;
use serde_json::Value;

use super::prewarm::ComposeJob;
use super::prewarm::PromptFacts;
use super::prewarm::StartupProbes;
use super::prewarm::compose;
use super::prompt_session::PromptPaths;
use super::prompt_session::SessionPrompt;
use super::prompt_session::SessionPromptInput;
use super::prompt_session::compose_session_prompt;
use super::prompt_session::compose_session_prompt_sections;
use super::prompt_session::read_session_prompt_files;
use super::prompt_session::read_session_prompt_sections_files;
use super::prompt_session::session_prompt_sections_wants;
use super::prompt_session::session_prompt_wants;
use super::route_surface::is_agent_owner;
use super::tool_pool::model_surface::workflow_disallows_agent_tool;
use super::tool_surface::unused_model_edit_tool_name;
use mixdog_core_prompt::prompt::probes::StartupObservations;

/// What a rebuild is composed from, besides the settings the composer reads itself.
#[derive(Clone)]
pub struct RebuildRequest {
    /// The thread's header: its prompt identity, folder, owner and workflow as they stand.
    pub header: Header,
    /// The workflow and orchestration texts the config gives now.
    pub target: WorkflowTarget,
    /// `liveDeniedTools`: the tools BP1 must not describe.
    pub denied: Vec<String>,
    /// `honoredSchemaAllowlist`.
    pub allow: Option<Vec<String>>,
    pub provider: String,
    pub model: String,
    /// The Git feature is on for the thread (`workflow_surface::denials::git_feature_on`): the startup Git facts are given.
    pub git_context: bool,
    /// The project whose instructions the prompt carries; `None` resolves it from the thread's folder.
    pub project: Option<String>,
    /// A harness preview's composition, which must not move the shared startup observations.
    pub preview: bool,
    /// The thread has sent nothing yet: [`PromptRebuild::sections`] follow every rule its prompt is composed from
    /// (`OwnedSections::base_revision`), not only what a conversation is told of.
    pub empty: bool,
}

/// Composes a thread's prompt from the settings as they stand.
#[async_trait]
pub trait PromptRebuild: Send + Sync + 'static {
    async fn rebuild(&self, request: RebuildRequest) -> Result<SessionPrompt, String>;

    /// Lightweight prompt-settings sections without rebuilding the full prompt or running
    /// shell/git/cwd startup probes. Returns `Ok(None)` when the implementation does not offer a
    /// separate lightweight path (callers fall back to [`Self::rebuild`]).
    async fn sections(&self, _request: &RebuildRequest) -> Result<Option<OwnedSections>, String> {
        Ok(None)
    }
}

/// `buildSkillManifest(collectPromptSkillsCached(cwd, config))`: the manifest of the skills a session working in `cwd` may see.
/// `owner`: the session's tool policy, so it is not offered what it cannot use.
#[async_trait]
pub trait PromptSkills: Send + Sync + 'static {
    async fn manifest(&self, cwd: &str, owner: Option<&SessionSurface>) -> Result<String, String>;
}

/// [`PromptSkills`] over the skill catalog: the skills not switched off, with their feature available
/// and inside their project scope for `cwd`, less those only the user invokes (the catalog reads the live
/// config for its gates), listed by `build_manifest`. A catalog that cannot be read is the error, not an empty list.
pub struct CatalogPromptSkills(pub Arc<SkillCatalog>);

#[async_trait]
impl PromptSkills for CatalogPromptSkills {
    async fn manifest(&self, cwd: &str, owner: Option<&SessionSurface>) -> Result<String, String> {
        let visible = self.0.model_skills(Path::new(cwd)).await.map_err(|error| error.to_string())?;
        let listed: Vec<&Skill> = visible.iter().map(Arc::as_ref).filter(|skill| owner.is_none_or(|owner| !denied_every_tool(skill, owner))).collect();
        Ok(build_manifest(&listed))
    }
}

/// The session's tool policy as `request` has it. The header's denials and allowlist are those of the prompt being
/// replaced, and an empty thread is composed without the old workflow overlay.
///
/// A read-only session's refusal of tools outside its list and catalog is left out: a thread that has only just begun has
/// neither yet, and a skill is left out only for a tool known to be denied.
fn surface_now(request: &RebuildRequest) -> SessionSurface {
    let mut header = request.header.clone();
    header.insert("disallowedTools".to_owned(), serde_json::json!(request.denied));
    match &request.allow {
        Some(allow) => {
            header.insert("schemaAllowedTools".to_owned(), serde_json::json!(allow));
        }
        None => {
            header.shift_remove("schemaAllowedTools");
        }
    }
    header.shift_remove("harnessDisabledTools");
    if request.empty {
        header.shift_remove("workflowOverlay");
    }
    let mut surface = SessionSurface::from_header(&header, Vec::new());
    surface.readonly = false;
    surface
}

/// A shipped skill that declares only tools, every one of them refused to `session`. A user's own skill is always listed.
fn denied_every_tool(skill: &Skill, session: &SessionSurface) -> bool {
    let dependencies = &skill.tool_dependencies.tool_dependencies;
    let refused = |dependency: &Value| {
        dependency.get("type").and_then(Value::as_str) == Some("tool")
            && dependency.get("value").and_then(Value::as_str).is_some_and(|name| session.refusal(name, None).is_some())
    };
    skill.source == SkillSource::Builtin && !dependencies.is_empty() && dependencies.iter().all(refused)
}

/// [`PromptRebuild`] over the prompt composition with the startup probes (`prewarm::compose`): read on
/// the io-interactive lane, assembled on the cpu-interactive lane, under the token of the turn it runs in.
pub struct ComposedPrompt {
    pub io: ToolIo,
    pub probes: Arc<StartupProbes>,
    pub observed: Arc<StartupObservations>,
    pub facts: Arc<PromptFacts>,
    /// `promptConfigSlice(config)`: the runtime's config as the prompt reads it.
    pub config: Arc<dyn Fn() -> Value + Send + Sync>,
    pub core_memory: CoreMemoryContext,
    pub skills: Arc<dyn PromptSkills>,
    /// `captureOriginalUserCwd()`: the prompt's env cwd of a session whose header names none.
    pub user_cwd: UserCwd,
}

/// The composition input, owned so the lane jobs can borrow it.
struct Owned {
    request: RebuildRequest,
    config: Value,
    session_id: String,
    cwd: String,
    project_id: Option<String>,
    agent: Option<String>,
    owner_is_agent: bool,
    agent_mode: bool,
    tool_free_role: bool,
    skip_agent_rules: bool,
    delegation_free: bool,
    system_prompt: String,
    profile_skip: ProfileSkip,
    omit: Vec<String>,
    core_memory: String,
    skill_manifest: String,
    isolated_worktree_root: Option<String>,
}

impl Owned {
    fn input(&self) -> SessionPromptInput<'_> {
        SessionPromptInput {
            session_id: &self.session_id,
            provider: &self.request.provider,
            model: &self.request.model,
            agent_mode: self.agent_mode,
            owner_is_agent: self.owner_is_agent,
            agent: self.agent.as_deref(),
            tool_free_role: self.tool_free_role,
            skip_agent_rules: self.skip_agent_rules,
            rule_omit_tools: &self.omit,
            allow_tools: self.request.allow.as_deref(),
            git_context: self.request.git_context,
            delegation_free: self.delegation_free,
            system_prompt: &self.system_prompt,
            profile_skip: self.profile_skip,
            cwd: Some(self.cwd.as_str()).filter(|cwd| !cwd.is_empty()),
            project_id: self.project_id.as_deref(),
            cwd_startup_entries: None,
            config: Some(&self.config),
            workflow_context: &self.request.target.pack_context,
            workflow_id: self.request.target.summary.get("id").and_then(Value::as_str).unwrap_or_default(),
            orchestration_context: &self.request.target.orchestration_context,
            agent_catalog_context: &self.request.target.agent_catalog_context,
            contact_catalog_context: &self.request.target.contact_catalog_context,
            orchestration_mode: &self.request.target.orchestration_mode,
            core_memory_context: &self.core_memory,
            instruction_files_context: None,
            skill_manifest: &self.skill_manifest,
            isolated_worktree_root: self.isolated_worktree_root.as_deref(),
        }
    }
}

/// The header key naming the folder an isolated worker's copy was made from.
pub const ISOLATED_SOURCE_CWD: &str = "isolatedSourceCwd";

/// The Core Memory a session's prompt carries at `cwd`, `None` when it carries none (a tool-free role, a profile that
/// skips memory). The prompt composition and a workspace move both take it from here.
pub async fn session_core_memory(memory: &CoreMemoryContext, header: &Header, cwd: &str, agent_id: &str, tool_free_role: bool) -> Option<String> {
    session_core_memory_of(memory, header, cwd, None, agent_id, tool_free_role).await
}

/// [`session_core_memory`] of the project `project` when one is named, else of the project at `cwd`.
async fn session_core_memory_of(
    memory: &CoreMemoryContext,
    header: &Header,
    cwd: &str,
    project: Option<&str>,
    agent_id: &str,
    tool_free_role: bool,
) -> Option<String> {
    let skipped = header.get("promptIdentity").and_then(|identity| identity.pointer("/profileSkip/memory")).and_then(Value::as_bool).unwrap_or(false);
    if tool_free_role || skipped {
        return None;
    }
    if let Some(project) = project {
        return Some(memory.load_project(project, agent_id).await);
    }
    // An isolated copy holds no project marker: its project is the one it was copied from.
    let source = header.get(ISOLATED_SOURCE_CWD).and_then(Value::as_str).map(str::trim).filter(|source| !source.is_empty());
    Some(memory.load(source.unwrap_or(cwd), agent_id).await)
}

/// How a notice names the workflow a prompt is composed with.
struct NamedWorkflow {
    name: Option<String>,
    file: String,
}

impl NamedWorkflow {
    fn name_in(self, sections: &mut OwnedSections) {
        sections.workflow_name = self.name;
        sections.workflow_file = self.file;
    }
}

impl ComposedPrompt {
    async fn prepare_owned(&self, request: RebuildRequest) -> Result<(Arc<Owned>, NamedWorkflow), String> {
        let header = &request.header;
        let text = |key: &str| header.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let identity = header.get("promptIdentity").cloned().unwrap_or(Value::Null);
        let flag = |key: &str| identity.get(key).and_then(Value::as_bool).unwrap_or(false);
        let skip = |key: &str| identity.pointer(&format!("/profileSkip/{key}")).and_then(Value::as_bool).unwrap_or(false);
        let owner_is_agent = is_agent_owner(&Value::Object(header.clone()));
        let agent = identity.get("agent").and_then(Value::as_str).filter(|agent| !agent.is_empty()).map(str::to_owned);
        let agent_mode = session_mode_of(header) == "agent";
        let no_tools = request.allow.as_ref().is_some_and(Vec::is_empty);
        let tool_free_role = owner_is_agent && no_tools;
        let cwd = text("cwd");
        let config = (self.config)();
        // `delegationDisabled(session, ownerIsAgent)` reads the workflow the session holds now.
        let delegation_free = !owner_is_agent && header.get("workflow").is_some_and(|workflow| workflow_disallows_agent_tool(workflow, agent_mode));
        // A delegated worker acts as no agent (`resolveSessionMode`): it carries the common and project entries, never an agent's own pool.
        let memory_agent = if owner_is_agent { "" } else { agent.as_deref().unwrap_or_default() };
        // A named project is the one the project instructions are read for (none in agent mode), and so the memory's.
        let memory_project = request.project.as_deref().filter(|_| !agent_mode);
        let core_memory_fut =
            async { session_core_memory_of(&self.core_memory, header, &cwd, memory_project, memory_agent, tool_free_role).await.unwrap_or_default() };
        // `opts.cwd || captureOriginalUserCwd()`.
        let prompt_cwd_fut = async {
            if cwd.is_empty() {
                self.user_cwd.captured_cwd(None).await.map_err(|error| error.to_string()).map(Option::unwrap_or_default)
            } else {
                Ok(cwd.clone())
            }
        };
        let owner_surface = surface_now(&request);
        let skill_manifest_fut = async { if no_tools { Ok(String::new()) } else { self.skills.manifest(&cwd, Some(&owner_surface)).await } };
        let (core_memory, prompt_cwd, skill_manifest) = tokio::join!(core_memory_fut, prompt_cwd_fut, skill_manifest_fut);
        let prompt_cwd = prompt_cwd?;
        let skill_manifest = skill_manifest?;
        let project_id = if tool_free_role || agent_mode {
            None
        } else if let Some(project) = request.project.clone() {
            Some(project)
        } else {
            let source = header.get(ISOLATED_SOURCE_CWD).and_then(Value::as_str).map(str::trim).filter(|source| !source.is_empty()).unwrap_or(&prompt_cwd);
            if source.is_empty() {
                None
            } else {
                // A folder of no project is told so: the composition would walk its parents for the marker again.
                let found = mixdog_services::memory::project::resolve_project_scope(self.io.durability, Some(source), None).await;
                found.ok().map(|project| project.unwrap_or_else(|| COMMON_PROJECT_ID.to_owned()))
            }
        };
        let mut omit = request.denied.clone();
        omit.push(unused_model_edit_tool_name(&request.model).to_owned());
        // `summary?.name || summary?.id || null`: the workflow the notice names.
        let summary = &request.target.summary;
        let name = ["name", "id"].iter().find_map(|key| summary.get(*key).and_then(Value::as_str).filter(|name| !name.is_empty())).map(str::to_owned);
        let paths = WorkflowPaths { root: self.facts.plugin_root.clone(), data: self.facts.data_dir.clone() };
        let workflow = NamedWorkflow { name, file: paths.file_of(summary).to_string_lossy().into_owned() };
        let isolated_worktree_root =
            header.get("isolatedWorktreeRoot").and_then(Value::as_str).map(str::trim).filter(|root| !root.is_empty()).map(str::to_owned);
        let owned = Arc::new(Owned {
            session_id: text("id"),
            system_prompt: identity.get("systemPrompt").and_then(Value::as_str).unwrap_or_default().to_owned(),
            skip_agent_rules: flag("skipAgentRules"),
            profile_skip: ProfileSkip { skills: skip("skills"), claudemd: skip("claudemd"), memory: skip("memory") },
            cwd: prompt_cwd,
            project_id,
            agent,
            owner_is_agent,
            agent_mode,
            tool_free_role,
            delegation_free,
            omit,
            core_memory,
            skill_manifest,
            isolated_worktree_root,
            config,
            request,
        });
        Ok((owned, workflow))
    }

    /// The startup observations a composition for `request` reads and records: a preview's is a private copy, so it
    /// neither moves the shared cache nor drains the probes a live thread is waiting on.
    fn observations(&self, request: &RebuildRequest) -> Arc<StartupObservations> {
        if request.preview { Arc::new(self.observed.detached()) } else { self.observed.clone() }
    }
}

#[async_trait]
impl PromptRebuild for ComposedPrompt {
    async fn rebuild(&self, request: RebuildRequest) -> Result<SessionPrompt, String> {
        let observed = self.observations(&request);
        let held = held_files(&request.header);
        let (owned, workflow) = self.prepare_owned(request).await?;
        let reads = {
            let owned = owned.clone();
            Arc::new(move |paths: PromptPaths<'_>| read_session_prompt_files(&owned.input(), &paths))
        };
        // The stamp of the profile the prompt is composed from. An agent's own session keeps no stamp.
        let stamp = owned.agent.clone().filter(|_| !owned.owner_is_agent).map(|agent| (agent, owned.agent_mode));
        let wants = SourceWants { profile_revision: stamp.clone(), ..session_prompt_wants(&owned.input()) };
        let assemble = Arc::new(move |paths: PromptPaths<'_>, sources: &RealSources<'_>| {
            let profile_revision = stamp.as_ref().map(|(agent, mixy)| sources.agent_profile_revision(agent, *mixy)).unwrap_or_default();
            let mut prompt = compose_session_prompt(&owned.input(), &paths, sources);
            prompt.profile_revision = profile_revision;
            prompt
        });
        let job: ComposeJob<SessionPrompt> = ComposeJob { wants, reads, assemble, held };
        let mut composed = compose(&self.io, &self.probes, &observed, self.facts.clone(), &turn_cancel(), job).await?;
        workflow.name_in(&mut composed.sections);
        Ok(composed)
    }

    async fn sections(&self, request: &RebuildRequest) -> Result<Option<OwnedSections>, String> {
        let observed = self.observations(request);
        let base = request.empty;
        let (owned, workflow) = self.prepare_owned(request.clone()).await?;
        let reads = {
            let owned = owned.clone();
            Arc::new(move |paths: PromptPaths<'_>| read_session_prompt_sections_files(&owned.input(), &paths, base))
        };
        let wants = session_prompt_sections_wants(&owned.input(), base);
        let assemble =
            Arc::new(move |paths: PromptPaths<'_>, sources: &RealSources<'_>| compose_session_prompt_sections(&owned.input(), &paths, sources, base));
        let job: ComposeJob<OwnedSections> = ComposeJob { wants, reads, assemble, held: held_files(&request.header) };
        let mut sections = compose(&self.io, &self.probes, &observed, self.facts.clone(), &turn_cancel(), job).await?;
        workflow.name_in(&mut sections);
        Ok(Some(sections))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use mixdog_app_protocol::v2::thread::SessionToolMode;
    use mixdog_app_protocol::v2::thread::ThreadSessionOptions;
    use mixdog_app_protocol::v2::thread::ToolProfile;
    use mixdog_core_session::session::session_options::write_header;

    struct NoSkills;
    #[async_trait]
    impl PromptSkills for NoSkills {
        async fn manifest(&self, _: &str, _: Option<&SessionSurface>) -> Result<String, String> {
            Ok(String::new())
        }
    }

    struct Fixed;
    impl mixdog_agent::env::Clock for Fixed {
        fn now_ms(&self) -> i64 {
            1_700_000_000_000
        }
    }

    /// A prompt composer over the data folder `data`, whose core-memory snapshot holds a common entry and one of project `alpha`.
    fn composer(data: &Path) -> ComposedPrompt {
        composer_with(data, serde_json::json!({}))
    }

    /// [`composer`] reading `config` as the runtime's prompt config.
    #[allow(clippy::disallowed_methods, reason = "the test writes its snapshot on the test thread")]
    pub(crate) fn composer_with(data: &Path, config: Value) -> ComposedPrompt {
        std::fs::write(
            data.join("core-memory.json"),
            serde_json::json!({ "version": 1, "revision": 1, "updatedAt": 0, "curated": [
                { "id": 1, "indexRevision": null, "summary": "prefers tabs", "projectId": null, "agentId": null, "updatedAt": 0 },
                { "id": 2, "indexRevision": null, "summary": "alpha builds with make", "projectId": "alpha", "agentId": null, "updatedAt": 0 }
            ] })
            .to_string(),
        )
        .unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let io = ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io };
        let processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager> =
            Arc::new(mixdog_spawn::LocalProcessManager::new(tokens.spawn_io, mixdog_spawn::ProcessConfig::default()));
        let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src");
        ComposedPrompt {
            io,
            probes: Arc::new(StartupProbes::new(io, tokens.cpu_interactive, processes)),
            observed: Arc::new(StartupObservations::new(Arc::new(Fixed))),
            facts: Arc::new(PromptFacts::from_process(plugin, data.to_path_buf(), None)),
            config: Arc::new(move || config.clone()),
            core_memory: CoreMemoryContext::new(tokens.durability_io, data.to_path_buf(), Arc::new(|| false)),
            skills: Arc::new(NoSkills),
            user_cwd: UserCwd::new(data, tokens.interactive_io),
        }
    }

    /// A delegated worker's header in `cwd`, with `extra` keys over it.
    fn worker_header(cwd: &Path, extra: Value) -> Header {
        let mut header = serde_json::json!({
            "id": "agent-1",
            "owner": "agent",
            "cwd": cwd.to_string_lossy(),
            "promptIdentity": { "systemPrompt": "", "skipAgentRules": false, "profileSkip": {}, "agent": "worker" },
        })
        .as_object()
        .unwrap()
        .clone();
        header.extend(extra.as_object().cloned().unwrap_or_default());
        header
    }

    fn request(header: Header, allow: Option<Vec<String>>) -> RebuildRequest {
        RebuildRequest {
            header,
            target: WorkflowTarget {
                summary: Value::Null,
                orchestration_mode: String::new(),
                pack_context: String::new(),
                orchestration_context: String::new(),
                agent_catalog_context: String::new(),
                contact_catalog_context: String::new(),
            },
            denied: Vec::new(),
            allow,
            provider: "anthropic".to_owned(),
            model: "claude-sonnet-4-5".to_owned(),
            git_context: false,
            project: None,
            preview: false,
            empty: false,
        }
    }

    #[allow(clippy::disallowed_methods, reason = "the test writes its marker on the test thread")]
    fn mark_project(dir: &Path, id: &str) {
        std::fs::create_dir_all(dir.join(".mixdog")).unwrap();
        std::fs::write(dir.join(".mixdog").join("project.id"), id).unwrap();
    }

    /// A prompt composed for a named project carries that project's Core Memory with its instructions, whatever the
    /// project of its folder; composed as a preview it leaves the shared startup observations alone.
    #[tokio::test(flavor = "multi_thread")]
    async fn a_named_project_brings_its_own_core_memory() {
        let data = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        mark_project(folder.path(), "beta");
        let composer = composer(data.path());
        let lead = serde_json::json!({
            "id": "lead-1",
            "cwd": folder.path().to_string_lossy(),
            "promptIdentity": { "systemPrompt": "", "skipAgentRules": false, "profileSkip": {}, "agent": null },
        })
        .as_object()
        .unwrap()
        .clone();
        let mut named = request(lead.clone(), None);
        named.project = Some("alpha".to_owned());
        named.preview = true;
        let core = composer.rebuild(named).await.unwrap().blocks.core.unwrap_or_default();
        assert!(core.contains("- prefers tabs\n- alpha builds with make"), "{core}");
        assert!(composer.observed.take_requests().is_empty(), "a preview queues no probe on the shared observations");
        let own = composer.rebuild(request(lead, None)).await.unwrap().blocks.core.unwrap_or_default();
        assert!(own.contains("- prefers tabs") && !own.contains("alpha builds with make"), "{own}");
    }

    struct NoSettings;
    impl mixdog_mcp::skill_catalog::SkillSettingsSource for NoSettings {
        fn current(&self) -> mixdog_mcp::skill_catalog::SkillSettings {
            mixdog_mcp::skill_catalog::SkillSettings::default()
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    #[allow(clippy::disallowed_methods, reason = "the test writes its skills on the test thread")]
    async fn no_owner_is_offered_a_shipped_skill_whose_every_tool_it_is_denied_now() {
        let data = tempfile::tempdir().unwrap();
        let roots: Vec<_> = [("builtin", SkillSource::Builtin), ("own", SkillSource::Global)]
            .into_iter()
            .map(|(folder, source)| mixdog_mcp::skills::SkillRoot { dir: data.path().join(folder), source, plugin: None })
            .collect();
        for (folder, name, tools) in [
            ("builtin", "settings", &["setup"][..]),
            ("builtin", "browsing", &["read", "handoff_user"]),
            ("builtin", "gated", &["office"]),
            ("builtin", "plain", &[]),
            ("own", "mine", &["setup"]),
        ] {
            let dir = data.path().join(folder).join(name);
            std::fs::create_dir_all(&dir).unwrap();
            let tools: String = tools.iter().map(|tool| format!("    - type: tool\n      value: {tool}\n")).collect();
            std::fs::write(dir.join("SKILL.md"), format!("---\nname: {name}\ndescription: Does it.\ndependencies:\n  tools:\n{tools}---\n\nBody.\n")).unwrap();
        }
        let catalog = SkillCatalog::new(
            data.path().to_path_buf(),
            mixdog_rt::testing::tokens().maintenance_io,
            Arc::new(move |_lane| roots.clone()),
            Arc::new(NoSettings),
            &mixdog_mcp::skills_watch::SkillsWatch::new(),
        );
        let mut composer = composer(data.path());
        composer.skills = Arc::new(CatalogPromptSkills(catalog));
        let listed = async |header: Header, denied: &[&str], allow: Option<Vec<String>>| {
            let mut request = request(header, allow);
            request.denied = denied.iter().map(|name| (*name).to_owned()).collect();
            let prompt = composer.rebuild(request).await.unwrap();
            let sent = format!("{:?}", prompt.blocks);
            ["browsing", "gated", "mine", "plain", "settings"].into_iter().filter(|name| sent.contains(&format!("- {name}: "))).collect::<Vec<_>>()
        };
        let worker = worker_header(data.path(), Value::Null);
        assert_eq!(listed(worker.clone(), &["office"], None).await, ["browsing", "mine", "plain"]);
        // Office was denied when the header was written and is allowed again.
        let was_denied = serde_json::json!({ "disallowedTools": ["office"], "harnessDisabledTools": ["office"] });
        assert_eq!(listed(worker_header(data.path(), was_denied), &[], None).await, ["browsing", "gated", "mine", "plain"]);
        let mut lead = worker;
        lead.shift_remove("owner");
        assert_eq!(listed(lead.clone(), &[], None).await, ["browsing", "gated", "mine", "plain", "settings"]);
        assert_eq!(listed(lead.clone(), &["office"], None).await, ["browsing", "mine", "plain", "settings"]);
        // A thread that has only just begun has no tool list or catalog yet.
        let begun = |options: ThreadSessionOptions| {
            let mut header = lead.clone();
            write_header(&options, &mut header);
            let allow = header.get("schemaAllowedTools").map(|names| serde_json::from_value(names.clone()).unwrap());
            (header, allow)
        };
        let (header, allow) = begun(ThreadSessionOptions { tool_mode: Some(SessionToolMode::Readonly), ..Default::default() });
        assert_eq!(listed(header, &[], allow).await, ["browsing", "gated", "mine", "plain", "settings"]);
        // The headless allowlist holds office and not setup.
        let (header, allow) = begun(ThreadSessionOptions { tool_profile: Some(ToolProfile::Headless), ..Default::default() });
        assert_eq!(listed(header, &[], allow).await, ["browsing", "gated", "mine", "plain"]);
    }

    /// A delegated worker's prompt carries the project's Core Memory as the Lead's does; a tool-free role still carries none.
    #[tokio::test(flavor = "multi_thread")]
    async fn an_agent_session_carries_the_core_memory() {
        let data = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();
        let composer = composer(data.path());
        let worker = composer.rebuild(request(worker_header(project.path(), Value::Null), None)).await.unwrap();
        let core = worker.blocks.core.unwrap_or_default();
        assert!(core.contains("# Core Memory\n- prefers tabs"), "{core}");
        let tool_free = composer.rebuild(request(worker_header(project.path(), Value::Null), Some(Vec::new()))).await.unwrap();
        assert!(!tool_free.blocks.core.unwrap_or_default().contains("# Core Memory"));
    }
}
