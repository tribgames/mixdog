//! The prompt of an empty thread composed again from the settings as they stand: the prompt half
//! of Node's turn-start reconcile (`tool-policy/policy-stage.mjs` `stagePolicy` + `applyPolicy`):
//! BP1 rules without the denied tools, BP2's stable context (meta, workflow, skills), BP3's core
//! (instruction files, core memory) and environment, and the prompt settings record.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::compact::blob_reads::turn_cancel;
use mixdog_core_api::domain::tool::ToolIo;
use mixdog_core_prompt::prompt::compose::ProfileSkip;
use mixdog_core_prompt::prompt::notice::OwnedSections;
use mixdog_core_prompt::prompt::real_sources::RealSources;
use mixdog_core_prompt::prompt::real_sources::SourceWants;
use mixdog_core_session::session::UserCwd;
use mixdog_core_session::session::thread_switches::WorkflowTarget;
use mixdog_mcp::skill_catalog::SkillCatalog;
use mixdog_mcp::skills::Skill;
use mixdog_mcp::skills::build_manifest;
use mixdog_services::memory::core::context::CoreMemoryContext;
use mixdog_store::agent_mode::session_mode_of;
use mixdog_store::schema::record::Header;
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
    /// The `git` tool is on the thread's surface.
    pub has_git_tool: bool,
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
#[async_trait]
pub trait PromptSkills: Send + Sync + 'static {
    async fn manifest(&self, cwd: &str) -> Result<String, String>;
}

/// [`PromptSkills`] over the skill catalog: the skills not switched off, with their feature available
/// and inside their project scope for `cwd` (the catalog reads the live config for its gates), listed
/// by `build_manifest`. A catalog that cannot be read is the error, not an empty list.
pub struct CatalogPromptSkills(pub Arc<SkillCatalog>);

/// `buildSkillManifest(skills)` over an already filtered list.
#[cfg(test)]
fn manifest_of(skills: &[Skill]) -> String {
    let listed: Vec<&Skill> = skills.iter().collect();
    build_manifest(&listed)
}

#[async_trait]
impl PromptSkills for CatalogPromptSkills {
    async fn manifest(&self, cwd: &str) -> Result<String, String> {
        let visible = self.0.visible_skills(Path::new(cwd)).await.map_err(|error| error.to_string())?;
        let listed: Vec<&Skill> = visible.iter().map(Arc::as_ref).collect();
        Ok(build_manifest(&listed))
    }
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
            has_git_tool: self.request.has_git_tool,
            delegation_free: self.delegation_free,
            system_prompt: &self.system_prompt,
            profile_skip: self.profile_skip,
            cwd: Some(self.cwd.as_str()).filter(|cwd| !cwd.is_empty()),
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

impl ComposedPrompt {
    async fn prepare_owned(&self, request: RebuildRequest) -> Result<(Arc<Owned>, Option<String>), String> {
        let header = &request.header;
        let text = |key: &str| header.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let identity = header.get("promptIdentity").cloned().unwrap_or(Value::Null);
        let flag = |key: &str| identity.get(key).and_then(Value::as_bool).unwrap_or(false);
        let skip = |key: &str| identity.pointer(&format!("/profileSkip/{key}")).and_then(Value::as_bool).unwrap_or(false);
        let owner_is_agent = is_agent_owner(&Value::Object(header.clone()));
        let agent = identity.get("agent").and_then(Value::as_str).filter(|agent| !agent.is_empty()).map(str::to_owned);
        let agent_mode = session_mode_of(header) == "agent";
        let tool_free_role = owner_is_agent && request.allow.as_ref().is_some_and(Vec::is_empty);
        let cwd = text("cwd");
        let config = (self.config)();
        // `delegationDisabled(session, ownerIsAgent)` reads the workflow the session holds now.
        let delegation_free = !owner_is_agent && header.get("workflow").is_some_and(|workflow| workflow_disallows_agent_tool(workflow, agent_mode));
        let core_memory_fut = async {
            if owner_is_agent {
                String::new()
            } else {
                self.core_memory.load(&cwd, agent.as_deref().unwrap_or_default()).await
            }
        };
        // `opts.cwd || captureOriginalUserCwd()`.
        let prompt_cwd_fut = async {
            if cwd.is_empty() {
                self.user_cwd.captured_cwd(None).await.map_err(|error| error.to_string()).map(Option::unwrap_or_default)
            } else {
                Ok(cwd.clone())
            }
        };
        let skill_manifest_fut = async {
            if tool_free_role || request.allow.as_ref().is_some_and(Vec::is_empty) {
                Ok(String::new())
            } else {
                self.skills.manifest(&cwd).await
            }
        };
        let (core_memory, prompt_cwd, skill_manifest) = tokio::join!(core_memory_fut, prompt_cwd_fut, skill_manifest_fut);
        let prompt_cwd = prompt_cwd?;
        let skill_manifest = skill_manifest?;
        let mut omit = request.denied.clone();
        omit.push(unused_model_edit_tool_name(&request.model).to_owned());
        // `summary?.name || summary?.id || null`: the workflow the notice names.
        let workflow_name =
            ["name", "id"].iter().find_map(|key| request.target.summary.get(*key).and_then(Value::as_str).filter(|name| !name.is_empty())).map(str::to_owned);
        let isolated_worktree_root =
            header.get("isolatedWorktreeRoot").and_then(Value::as_str).map(str::trim).filter(|root| !root.is_empty()).map(str::to_owned);
        let owned = Arc::new(Owned {
            session_id: text("id"),
            system_prompt: identity.get("systemPrompt").and_then(Value::as_str).unwrap_or_default().to_owned(),
            skip_agent_rules: flag("skipAgentRules"),
            profile_skip: ProfileSkip { skills: skip("skills"), claudemd: skip("claudemd"), memory: skip("memory") },
            cwd: prompt_cwd,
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
        Ok((owned, workflow_name))
    }
}

#[async_trait]
impl PromptRebuild for ComposedPrompt {
    async fn rebuild(&self, request: RebuildRequest) -> Result<SessionPrompt, String> {
        let (owned, workflow_name) = self.prepare_owned(request).await?;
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
        let job: ComposeJob<SessionPrompt> = ComposeJob { wants, reads, assemble };
        let mut composed = compose(&self.io, &self.probes, &self.observed, self.facts.clone(), &turn_cancel(), job).await?;
        composed.sections.workflow_name = workflow_name;
        Ok(composed)
    }

    async fn sections(&self, request: &RebuildRequest) -> Result<Option<OwnedSections>, String> {
        let (owned, workflow_name) = self.prepare_owned(request.clone()).await?;
        let reads = {
            let owned = owned.clone();
            Arc::new(move |paths: PromptPaths<'_>| read_session_prompt_sections_files(&owned.input(), &paths))
        };
        let wants = session_prompt_sections_wants(&owned.input());
        let assemble = Arc::new(move |paths: PromptPaths<'_>, sources: &RealSources<'_>| compose_session_prompt_sections(&owned.input(), &paths, sources));
        let job: ComposeJob<OwnedSections> = ComposeJob { wants, reads, assemble };
        let mut sections = compose(&self.io, &self.probes, &self.observed, self.facts.clone(), &turn_cancel(), job).await?;
        sections.workflow_name = workflow_name;
        Ok(Some(sections))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use mixdog_mcp::skill_deps::SkillToolDependencies;
    use mixdog_mcp::skills::SkillSource;

    use super::*;

    fn skill(name: &str, when: &str) -> Skill {
        Skill {
            name: name.to_owned(),
            description: String::new(),
            when_to_use: when.to_owned(),
            file_path: PathBuf::new(),
            source: SkillSource::Global,
            plugin: None,
            requires: Vec::new(),
            tool_dependencies: SkillToolDependencies::none(),
        }
    }

    /// `buildSkillManifest` over the prompt's skills (its text is `build_manifest`'s own Node golden):
    /// none is no manifest, names are sorted, and every skill is listed however many there are.
    #[test]
    fn the_prompt_lists_the_visible_skills_as_node_does() {
        assert_eq!(manifest_of(&[]), "");
        let two = manifest_of(&[skill("pdf", "Read or create PDF files."), skill("Tidy", "Clean up code.")]);
        assert!(
            two.starts_with(
                "# available-skills\nSelection triggers and linked tools.\n<available_skills>\n- pdf: Read or create PDF files.\n- Tidy: Clean up code.\n"
            ),
            "{two}"
        );
        let many: Vec<Skill> = (0..90).map(|n| skill(&format!("skill-{n:03}"), "use it when asked")).collect();
        let listed = manifest_of(&many);
        assert!(listed.contains("- skill-089: use it when asked") && !listed.contains("omitted"));
    }
}
