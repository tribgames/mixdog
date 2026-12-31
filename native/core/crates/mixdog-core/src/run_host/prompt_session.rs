//! `composeSessionSystem` (`session-prompt-composition.mjs`) and the steps around it: the
//! environment settle after creation, the route-change refresh and the conversation reset.
//!
//! Creation, in the order `createSession` runs it:
//! 1. [`compose_session_prompt`] -> [`SessionPrompt`] (`composeSessionSystem` + `seedSessionMessages`);
//! 2. the tool surface and the deferred manifest are applied to the blocks by `run_host`
//!    (`tool_surface::apply`, over [`SystemBlocks::node_messages`] and back with
//!    [`SystemBlocks::from_node_messages`]);
//! 3. [`refresh_environment`] adds the `# Session` block (`refreshSessionBp3Environment`).

use std::path::Path;

use mixdog_js::js_trim;
use mixdog_store::schema::record::Header;
use mixdog_store::schema::record::HeaderChange;
use mixdog_tools::policy::surface::SessionClass;
use serde_json::Map;
use serde_json::Value;
use sha2::Digest;
use sha2::Sha256;

use crate::run_host::rules::LeadPart;
use crate::run_host::rules::ProjectInstructionPart;
use crate::run_host::rules::RuleReader;
use crate::run_host::rules::build_agent_role_content;
use crate::run_host::rules::build_base_rules;
use crate::run_host::rules::build_lead_role_content;
use crate::run_host::rules::build_mixy_role_content;
use crate::run_host::rules::build_project_instruction_parts;
use crate::run_host::rules::format_project_instructions;
use crate::run_host::rules::project_instruction_files;
use crate::run_host::rules::read_base_rule_files;
use crate::run_host::rules::read_harness_meta_files;
use crate::run_host::rules::read_project_instruction_files;
use crate::run_host::rules::read_role_rule_files;
use crate::run_host::rules::read_rule_section_files;
use crate::run_host::rules::reorder_role_slices;
use crate::run_host::rules::rule_sections;
use crate::run_host::rules_lead::LeadPaths;
use crate::run_host::rules_lead::build_lead_language;
use crate::run_host::rules_lead::build_lead_language_content;
use crate::run_host::rules_lead::build_lead_meta_content;
use crate::run_host::rules_lead::read_lead_files;
use crate::run_host::rules_lead::user_common;
use mixdog_core_base::rooms::ids::MIXY_AGENT_ID;
use mixdog_core_prompt::prompt::blocks::SystemBlocks;
use mixdog_core_prompt::prompt::compose::PART_SEPARATOR;
use mixdog_core_prompt::prompt::compose::ProfileSkip;
use mixdog_core_prompt::prompt::compose::RoleSource;
use mixdog_core_prompt::prompt::compose::Slices;
use mixdog_core_prompt::prompt::compose::compose_system_prompt;
use mixdog_core_prompt::prompt::compose::persona_agent;
use mixdog_core_prompt::prompt::compose::role_source;
use mixdog_core_prompt::prompt::notice::OwnedSections;
use mixdog_core_prompt::prompt::notice::render_files;
use mixdog_core_prompt::prompt::real_sources::SourceWants;
use mixdog_core_prompt::prompt::source_files::PromptFiles;
use mixdog_core_prompt::prompt::sources::PromptSources;
use mixdog_core_session::session::worktree::PromptRewrite;
use mixdog_core_session::session::worktree::PromptView;
use mixdog_core_session::session::worktree::pending_workspace_reroot;
use mixdog_core_session::session::worktree::route_prompt_refresh;

/// The shipped rules and the data directory the composition reads (`mixdogRoot()`,
/// `resolvePluginData()`), and the files it reads them through.
#[derive(Clone, Copy)]
pub struct PromptPaths<'a> {
    pub plugin_root: &'a Path,
    pub data_dir: &'a Path,
    pub files: &'a dyn PromptFiles,
}

/// Reads, through `paths.files`, the rule, model-rule, project-instruction, `harness.json`, and Lead files
/// [`compose_session_prompt`] asks for with `input`.
pub fn read_session_prompt_files(input: &SessionPromptInput, paths: &PromptPaths) {
    super::tail::read_model_rule_files(paths.files, paths.plugin_root, paths.data_dir);
    read_session_prompt_sections_files(input, paths, true);
}

/// Reads, through `paths.files`, the files [`compose_session_prompt_sections`] asks for with `base`.
pub fn read_session_prompt_sections_files(input: &SessionPromptInput, paths: &PromptPaths, base: bool) {
    let plan = Plan::of(input);
    let (files, root, data_dir) = (paths.files, paths.plugin_root, paths.data_dir);
    if !plan.skip_rules {
        if base {
            read_base_rule_files(files, root, data_dir);
            read_role_rule_files(files, root, data_dir, input.owner_is_agent, plan.agent_mode && plan.mixy);
        }
        read_rule_section_files(files, root, data_dir, &rule_reader(input, &plan));
    }
    if plan.include_project_instructions {
        read_project_instruction_files(files, data_dir, input.project_id, input.cwd);
    }
    if plan.lead {
        read_lead_files(&LeadPaths { plugin_root: root, data_dir, config: input.config, files }, plan.include_style);
    }
}

/// The source calls [`compose_session_prompt_sections`] makes with `input` and `base` (no shell, git, cwd-entry,
/// or role-catalog probes).
pub fn session_prompt_sections_wants(input: &SessionPromptInput, base: bool) -> SourceWants {
    let plan = Plan::of(input);
    let mut wants = SourceWants { profile_files: plan.profile().map(str::to_owned), ..SourceWants::default() };
    if plan.agent_mode && base {
        wants.identity = Some(plan.agent.unwrap_or(MIXY_AGENT_ID).to_owned());
    }
    if let Instructions::Load = plan.instructions {
        wants.instruction_files = Some((plan.config_mode.cloned(), input.cwd.map(str::to_owned)));
    }
    wants
}

/// The source calls [`compose_session_prompt`] makes with `input`, for its read step.
pub fn session_prompt_wants(input: &SessionPromptInput) -> SourceWants {
    let plan = Plan::of(input);
    let mut wants = session_prompt_sections_wants(input, true);
    if let RoleSource::Catalog(..) = role_source(plan.skip_role_catalog, input.agent, Some(input.provider)) {
        wants.role_catalog = true;
    }
    wants.persona = plan.profile().map(str::to_owned);
    if let Some(shell) = plan.shell {
        shell.want(&mut wants);
    }
    wants
}

/// What [`compose_session_prompt`] builds from its input, decided once: the composition follows it and its read step
/// reads for it.
struct Plan<'a> {
    /// No rules at all (`opts.skipAgentRules`, or a role without tools).
    skip_rules: bool,
    /// The Lead's role, meta and language parts.
    lead: bool,
    /// A Lead in agent mode.
    agent_mode: bool,
    agent: Option<&'a str>,
    mixy: bool,
    skip_role_catalog: bool,
    /// The output style is part of the meta and language parts.
    include_style: bool,
    /// `instructionFiles` as the prompt config states it; `None` reads the stored setting.
    config_mode: Option<&'a Value>,
    instructions: Instructions<'a>,
    /// User-authored `data_dir/projects/{common,<slug>}.md`, skipped for bots and tool-free roles.
    include_project_instructions: bool,
    /// The shell environment's calls; `None` for a role without tools.
    shell: Option<ShellCalls<'a>>,
}

/// Where a prompt's instruction files come from.
#[derive(Clone, Copy)]
enum Instructions<'a> {
    None,
    Given(&'a str),
    Load,
}

impl<'a> Plan<'a> {
    /// The agent whose own role and persona files the prompt carries.
    fn profile(&self) -> Option<&'a str> {
        persona_agent(self.skip_role_catalog, self.agent)
    }

    fn of(input: &SessionPromptInput<'a>) -> Self {
        // A prompt config without the key states `undefined`, which normalizes to the default; no config reads the stored setting.
        static UNSTATED: Value = Value::Null;
        let skip_rules = input.skip_agent_rules || input.tool_free_role;
        let lead = !input.owner_is_agent && !skip_rules;
        let agent_mode = lead && input.agent_mode;
        let agent = input.agent.filter(|agent| !agent.is_empty());
        let mixy = agent.unwrap_or(MIXY_AGENT_ID) == MIXY_AGENT_ID;
        let instructions = match input.instruction_files_context {
            _ if input.tool_free_role || input.profile_skip.claudemd || input.agent_mode => Instructions::None,
            Some(text) => Instructions::Given(text),
            None => Instructions::Load,
        };
        Self {
            skip_rules,
            lead,
            agent_mode,
            agent,
            mixy,
            skip_role_catalog: !input.owner_is_agent && matches!(agent, None | Some(MIXY_AGENT_ID)) && !(agent_mode && mixy),
            include_style: !input.agent_mode,
            config_mode: input.config.map(|config| config.get("instructionFiles").unwrap_or(&UNSTATED)),
            instructions,
            include_project_instructions: !(input.tool_free_role || input.agent_mode),
            shell: (!input.tool_free_role).then(|| shell_calls(input.cwd, input.cwd_startup_entries, input.git_context)),
        }
    }
}

/// The source calls of the shell environment block.
#[derive(Clone, Copy)]
struct ShellCalls<'a> {
    cwd: Option<&'a str>,
    /// `git_line(cwd)`.
    git: bool,
    /// `cwd_entries(cwd)`, for a folder whose listing was not given.
    entries: Option<&'a str>,
}

fn shell_calls<'a>(cwd: Option<&'a str>, cwd_startup_entries: Option<&str>, git_context: bool) -> ShellCalls<'a> {
    let cwd = cwd.filter(|cwd| !cwd.is_empty());
    ShellCalls { cwd, git: git_context, entries: cwd.filter(|_| cwd_startup_entries.is_none()) }
}

impl ShellCalls<'_> {
    fn want(&self, wants: &mut SourceWants) {
        wants.shell_tools = true;
        if self.git {
            wants.git = Some(self.cwd.map(str::to_owned));
        }
        wants.cwd_entries = self.entries.map(str::to_owned);
    }
}

/// What `composeSessionSystem` reads of the session options and the resolved tool surface.
#[derive(Debug, Clone, Copy, Default)]
pub struct SessionPromptInput<'a> {
    pub session_id: &'a str,
    pub provider: &'a str,
    pub model: &'a str,
    /// `sessionMode === 'agent'`.
    pub agent_mode: bool,
    /// `surface.ownerIsAgent`.
    pub owner_is_agent: bool,
    /// `surface.resolvedAgent`.
    pub agent: Option<&'a str>,
    /// `ownerIsAgent && surface.schemaAllowedTools.length === 0`.
    pub tool_free_role: bool,
    /// `opts.skipAgentRules === true`.
    pub skip_agent_rules: bool,
    /// `surface.ruleOmitTools` and `surface.schemaAllowedTools`.
    pub rule_omit_tools: &'a [String],
    pub allow_tools: Option<&'a [String]>,
    /// The Git feature is on for the session (`workflow_surface::denials::git_feature_on`): the startup Git facts are given.
    pub git_context: bool,
    /// `delegationDisabled({ ...opts, sessionMode }, ownerIsAgent)`.
    pub delegation_free: bool,
    /// `opts.systemPrompt || ''`.
    pub system_prompt: &'a str,
    pub profile_skip: ProfileSkip,
    /// `opts.cwd || captureOriginalUserCwd()`; `None` when neither names a directory.
    pub cwd: Option<&'a str>,
    /// Optional pre-resolved project id (from `resolve_project_scope`; `COMMON_PROJECT_ID` for none); when `None`, resolved from `cwd` via `PromptFiles`.
    pub project_id: Option<&'a str>,
    /// `opts.cwdStartupEntries` (an off-thread listing); `None` lists the directory now.
    pub cwd_startup_entries: Option<&'a str>,
    /// `promptConfigSlice(opts.promptConfig)`; `None` reads the config file.
    pub config: Option<&'a Value>,
    pub workflow_context: &'a str,
    /// The id of the workflow `workflow_context` is the pack of.
    pub workflow_id: &'a str,
    /// `opts.leadWorkflowParts` (ignored for an agent-owned session).
    pub orchestration_context: &'a str,
    pub agent_catalog_context: &'a str,
    pub contact_catalog_context: &'a str,
    /// `opts.orchestrationMode || ''`.
    pub orchestration_mode: &'a str,
    pub core_memory_context: &'a str,
    /// `opts.instructionFilesContext`; `None` loads them for `cwd`.
    pub instruction_files_context: Option<&'a str>,
    /// `buildSkillManifest(surface.skills)`.
    pub skill_manifest: &'a str,
    /// When an agent runs inside an isolated checkout copy, the copy's worktree root.
    pub isolated_worktree_root: Option<&'a str>,
}

/// The prompt a new session starts with: the blocks (the `env` block is `sessionEnvironment`,
/// before the `# Session` block) and the header fields `buildSessionRecord` derives from them.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionPrompt {
    pub blocks: SystemBlocks,
    /// `bp3EnvironmentContext`: the environment tail the refreshes rebuild the `env` block from.
    pub environment_tail: String,
    pub prompt_identity: Value,
    pub prompt_settings: Value,
    /// The sections `prompt_settings` is the record of (`promptSettingsSections`): what a conversation's
    /// settings are compared with at its turn start (`notice::stage_prompt_settings_notice`).
    pub sections: OwnedSections,
    /// `{ id, name }` or null.
    pub response_language: Value,
    /// `agentProfileRevision`: the stamp of the profile files the prompt was composed from; empty where no stamp is
    /// kept (an agent's own session, an invalid agent id) and until a rebuild that reads the files fills it.
    pub profile_revision: String,
    /// `bp3HasProjectInstructions`: whether BP3 `core` contains a harness-appended `# Project Instructions` slice.
    pub has_project_instructions: bool,
}

impl SessionPrompt {
    /// Writes the prompt's header fields in the order Node's record carries them
    /// (`buildSessionRecord`): the blocks, `promptIdentity`, `promptSettings`, `responseLanguage`,
    /// `bp3EnvironmentContext`, `bp3EnvSplit`, `sessionStartMetaInjected`.
    pub fn write(&self, header: &mut Header) {
        self.blocks.write(header);
        header.insert("promptIdentity".into(), self.prompt_identity.clone());
        header.insert("promptSettings".into(), self.prompt_settings.clone());
        header.insert("responseLanguage".into(), self.response_language.clone());
        header.insert("bp3EnvironmentContext".into(), Value::String(self.environment_tail.clone()));
        header.insert("bp3EnvSplit".into(), Value::Bool(true));
        if self.has_project_instructions {
            header.insert("bp3HasProjectInstructions".into(), Value::Bool(true));
        } else {
            header.shift_remove("bp3HasProjectInstructions");
        }
        header.insert("sessionStartMetaInjected".into(), Value::Bool(false));
    }
}

/// Whether a compaction rebuilds the prompt of the session of `header`: one that names what it was composed from.
pub(crate) fn rebuilds_prompt(header: &Header) -> bool {
    header.get("promptIdentity").is_some_and(Value::is_object)
}

/// `scratchEnvironmentLine(sessionId)`.
pub fn scratch_environment_line(session_id: &str, owner_is_agent: bool, sources: &dyn PromptSources) -> String {
    sources.scratch_dir(session_id).filter(|dir| !dir.is_empty()).map_or_else(String::new, |dir| {
        let var = mixdog_tools::exec::SCRATCH_VAR;
        let stays = scratch_stays(owner_is_agent);
        format!("- Scratch: {dir} — {var} in shell commands; only for files you report or show to the user. {stays} Copies, builds and other working files go to TEMP, which is cleaned up.")
    })
}

/// How long files stay in a Scratch folder, for the agent whose it is or the conversation above it.
pub(crate) const fn scratch_stays(owner_is_agent: bool) -> &'static str {
    if owner_is_agent {
        "What stays there for 7 days after you finish is what an answer names by its path."
    } else {
        "What stays for 7 days in a finished agent's Scratch is what an answer names by its path."
    }
}

/// Compact notice telling an isolated worker (or sub-agent confined to the same copy) its copy root,
/// that paths in the brief map into it, what write/process boundaries are enforced vs. not
/// OS-sandboxed, and that changes stay in the copy until Lead integrates.
pub fn isolated_worker_notice(worktree_root: &str) -> String {
    format!(
        "You are running in an isolated checkout copy rooted at {worktree_root}; repository paths named in the brief (including absolute paths pointing at the Lead's checkout) map to the corresponding paths inside this copy. File-tool writes and process working directories outside this copy are refused, but arbitrary shell commands are not OS-sandboxed against absolute paths—never target the Lead's checkout path from shell commands. Nothing lands in the Lead's tree at turn end; Lead integrates this copy when work is done."
    )
}

/// `buildShellEnvironmentContext`: the Cwd, shell, scratch, tools, git and listing facts.
fn shell_environment_context(
    calls: ShellCalls<'_>,
    cwd_startup_entries: Option<&str>,
    owner_is_agent: bool,
    session_id: &str,
    sources: &dyn PromptSources,
) -> String {
    let cwd_line = match calls.cwd {
        Some(cwd) if owner_is_agent => format!("- Cwd: {cwd} — the active Project root; relative paths and shell commands resolve here."),
        Some(_) => "- Relative paths and shell commands resolve in the active Project shown by Session Cwd.".to_owned(),
        None => String::new(),
    };
    let shell = sources.shell_name();
    let git = if calls.git { sources.git_line(calls.cwd) } else { String::new() };
    let entries = match calls.entries {
        Some(cwd) => sources.cwd_entries(cwd),
        None => calls.cwd.and(cwd_startup_entries).unwrap_or_default().to_owned(),
    };
    [
        cwd_line,
        format!("- Shell: {shell}; use its syntax."),
        scratch_environment_line(session_id, owner_is_agent, sources),
        sources.shell_tools_line(),
        git,
        entries,
    ]
    .into_iter()
    .filter(|line| !line.is_empty())
    .collect::<Vec<_>>()
    .join("\n")
}

/// What `buildWorkspacePromptContext` reads of a session being re-rooted.
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkspaceFacts<'a> {
    pub session_id: &'a str,
    pub owner_is_agent: bool,
    /// `owner === 'agent'` with `schemaAllowedTools` an empty list.
    pub tool_free_role: bool,
    /// The Git feature is on for the session (`workflow_surface::denials::git_feature_on`).
    pub git_context: bool,
    /// `session.skipInstructionFiles === true`.
    pub skip_instruction_files: bool,
    /// `sessionModeOf(session) === 'agent'`.
    pub agent_mode: bool,
}

/// `{ environmentContext, instructionFilesContext }` for a session re-rooted at `cwd`;
/// `None` keeps what the session has.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceContext {
    pub environment_context: Option<String>,
    pub instruction_files_context: Option<String>,
}

/// `buildWorkspacePromptContext(session, cwd, { instructionFilesMode })`: `config_mode` is the
/// in-memory `instructionFiles` setting, `None` the stored one.
pub fn workspace_prompt_context(facts: &WorkspaceFacts, cwd: &str, config_mode: Option<&Value>, sources: &dyn PromptSources) -> WorkspaceContext {
    let Some((shell, instructions)) = workspace_plan(facts, cwd) else {
        return WorkspaceContext { environment_context: None, instruction_files_context: None };
    };
    let environment = shell_environment_context(shell, None, facts.owner_is_agent, facts.session_id, sources);
    let instructions = instructions.then(|| sources.instruction_files(config_mode, Some(cwd)));
    WorkspaceContext { environment_context: Some(environment), instruction_files_context: instructions }
}

/// The source calls [`workspace_prompt_context`] makes, for its read step.
pub fn workspace_prompt_wants(facts: &WorkspaceFacts, cwd: &str, config_mode: Option<&Value>) -> SourceWants {
    let mut wants = SourceWants::default();
    if let Some((shell, instructions)) = workspace_plan(facts, cwd) {
        shell.want(&mut wants);
        if instructions {
            wants.instruction_files = Some((config_mode.cloned(), Some(cwd.to_owned())));
        }
    }
    wants
}

/// What [`workspace_prompt_context`] builds: the shell environment's calls and whether it loads the instruction
/// files; `None` for a role without tools, which keeps what it has.
fn workspace_plan<'a>(facts: &WorkspaceFacts, cwd: &'a str) -> Option<(ShellCalls<'a>, bool)> {
    (!facts.tool_free_role).then(|| (shell_calls(Some(cwd), None, facts.git_context), !(facts.skip_instruction_files || facts.agent_mode)))
}

/// The rule slices of `sessionRolePromptFields` that depend on the role.
struct RoleFields {
    role_rules: String,
    identity_context: String,
    mixy_rules: String,
    skip_role_catalog: bool,
    skip_persona: bool,
}

fn role_fields(input: &SessionPromptInput, plan: &Plan<'_>, paths: &PromptPaths, sources: &dyn PromptSources) -> RoleFields {
    let (lead, agent_mode, agent, mixy) = (plan.lead, plan.agent_mode, plan.agent, plan.mixy);
    let include_brief = !input.delegation_free;
    let (files, root, data_dir) = (paths.files, paths.plugin_root, paths.data_dir);
    if plan.skip_rules {
        return RoleFields {
            role_rules: String::new(),
            identity_context: String::new(),
            mixy_rules: String::new(),
            skip_role_catalog: plan.skip_role_catalog,
            skip_persona: plan.skip_role_catalog,
        };
    }
    // A Lead's role files are read for a coding Lead or a bot chat; their tool routes follow that class's harness list.
    let lead_class = SessionClass::from_flags(false, agent_mode, false);
    let role_rules = if input.owner_is_agent {
        build_agent_role_content(files, root, Some(data_dir))
    } else {
        build_lead_role_content(files, root, Some(data_dir), include_brief, LeadPart::Common, lead_class)
    };
    let mut identity_context = String::new();
    let mut mixy_rules = String::new();
    if lead {
        let identity = if agent_mode {
            sources.agent_mode_identity_line(agent.unwrap_or(MIXY_AGENT_ID))
        } else {
            build_lead_role_content(files, root, Some(data_dir), include_brief, LeadPart::Identity, lead_class)
        };
        if !identity.is_empty() {
            identity_context = format!("# Identity\n\n{identity}");
        }
    }
    if agent_mode && mixy {
        mixy_rules = build_mixy_role_content(files, root, Some(data_dir), input.rule_omit_tools, input.allow_tools, input.owner_is_agent);
    }
    let meta = read_harness_meta_files(files, data_dir);
    let mut slots = [
        ((!agent_mode).then_some("lead-identity"), identity_context),
        (Some(if input.owner_is_agent { "agent" } else { "lead" }), role_rules),
        (Some("mixy"), mixy_rules),
    ];
    reorder_role_slices(&meta, &mut slots);
    let [(_, identity_context), (_, role_rules), (_, mixy_rules)] = slots;
    RoleFields { role_rules, identity_context, mixy_rules, skip_role_catalog: plan.skip_role_catalog, skip_persona: plan.skip_role_catalog }
}

fn rule_reader<'a>(input: &SessionPromptInput<'a>, plan: &Plan<'_>) -> RuleReader<'a> {
    RuleReader {
        omit_tools: input.rule_omit_tools,
        allow_tools: input.allow_tools,
        owner_is_agent: input.owner_is_agent,
        bot_mode: plan.agent_mode,
        include_lead_brief: !input.delegation_free,
        mixy: plan.agent_mode && plan.mixy,
    }
}

/// The rules a prompt carries: BP1's and the role's.
struct Rules {
    base: String,
    role: RoleFields,
}

fn rules_of(input: &SessionPromptInput, plan: &Plan<'_>, paths: &PromptPaths, sources: &dyn PromptSources) -> Rules {
    let base = if plan.skip_rules {
        String::new()
    } else {
        build_base_rules(
            paths.files,
            paths.plugin_root,
            Some(paths.data_dir),
            input.provider,
            input.model,
            input.rule_omit_tools,
            input.allow_tools,
            input.owner_is_agent,
            plan.agent_mode,
        )
    };
    Rules { base, role: role_fields(input, plan, paths, sources) }
}

/// The user's project instructions a prompt carries.
fn project_parts(input: &SessionPromptInput, plan: &Plan<'_>, paths: &PromptPaths) -> Vec<ProjectInstructionPart> {
    if !plan.include_project_instructions {
        return Vec::new();
    }
    let meta = read_harness_meta_files(paths.files, paths.data_dir);
    build_project_instruction_parts(paths.files, paths.data_dir, input.project_id, input.cwd, &meta)
}

/// `OwnedSections::base_revision`.
fn base_revision(input: &SessionPromptInput, rules: &Rules) -> String {
    let mut hash = Sha256::new();
    for part in [
        input.provider,
        input.model,
        &rules.base,
        &rules.role.role_rules,
        &rules.role.identity_context,
        &rules.role.mixy_rules,
        input.agent_catalog_context,
        input.contact_catalog_context,
    ] {
        hash.update(part);
        hash.update("\0");
    }
    hash.finalize().iter().take(12).map(|byte| format!("{byte:02x}")).collect()
}

/// The prompt's instruction files as its plan has them, before the profile's skip.
fn instruction_files(input: &SessionPromptInput, plan: &Plan<'_>, sources: &dyn PromptSources) -> String {
    match plan.instructions {
        Instructions::None => String::new(),
        Instructions::Given(text) => text.to_owned(),
        Instructions::Load => sources.instruction_files(plan.config_mode, input.cwd),
    }
}

/// `promptSettingsSections`: the Lead's meta and language parts, the workflow and orchestration a coding Lead carries,
/// `instruction_files` and the Core Memory less what the profile skips, `project` and the user's other files.
fn sections_of(
    input: &SessionPromptInput,
    plan: &Plan<'_>,
    paths: &PromptPaths,
    sources: &dyn PromptSources,
    instruction_files: &str,
    project: &[ProjectInstructionPart],
    base_revision: String,
) -> OwnedSections {
    let lead_only = plan.lead;
    let lead_paths = LeadPaths { plugin_root: paths.plugin_root, data_dir: paths.data_dir, config: input.config, files: paths.files };
    let include_style = plan.include_style;
    let meta_context = if lead_only { build_lead_meta_content(&lead_paths, include_style) } else { String::new() };
    let locale = sources.system_locale();
    let language_context = if lead_only { build_lead_language_content(&lead_paths, include_style, &locale) } else { String::new() };
    let part = |text| if input.owner_is_agent { "" } else { text };
    let coding_lead = !input.owner_is_agent && !input.agent_mode;
    let response_language = if lead_only {
        build_lead_language(&lead_paths, &locale).map_or(Value::Null, |(id, name)| serde_json::json!({ "id": id, "name": name }))
    } else {
        Value::Null
    };
    let (custom_rules, shipped_rules) =
        if plan.skip_rules { Default::default() } else { rule_sections(paths.files, paths.plugin_root, paths.data_dir, &rule_reader(input, plan)) };
    let style_common = if lead_only && include_style { user_common(&lead_paths) } else { None };
    let style_common = style_common.map(|(path, text)| format!("## {}\n\n{text}", path.display())).unwrap_or_default();
    OwnedSections {
        meta: meta_context,
        // A delegated worker gets no workflow pack (owner-approved difference from Node, B-12): its own rules carry the approval policy.
        workflow: part(input.workflow_context).to_owned(),
        workflow_id: part(input.workflow_id).to_owned(),
        workflow_name: None,
        workflow_file: String::new(),
        orchestration: if coding_lead { input.orchestration_context.to_owned() } else { String::new() },
        orchestration_mode: if coding_lead { input.orchestration_mode.to_owned() } else { String::new() },
        skills: input.skill_manifest.to_owned(),
        language: language_context,
        instruction_files: if input.profile_skip.claudemd { String::new() } else { instruction_files.to_owned() },
        core_memory: if input.profile_skip.memory { String::new() } else { input.core_memory_context.to_owned() },
        instruction_files_mode: sources.instruction_files_mode(plan.config_mode),
        response_language,
        project_instructions: render_files("projectInstructions", &project_instruction_files(paths.data_dir, project)),
        custom_rules,
        shipped_rules,
        style_common,
        agent_profile: plan.profile().map(|agent| sources.agent_profile_files(agent)).unwrap_or_default(),
        base_revision,
    }
}

/// Computes only [`OwnedSections`] without running shell/git/cwd probes or assembling system prompt blocks; the
/// `base_revision`, whose many rule files only an empty thread follows, with `base`.
pub fn compose_session_prompt_sections(input: &SessionPromptInput, paths: &PromptPaths, sources: &dyn PromptSources, base: bool) -> OwnedSections {
    let plan = Plan::of(input);
    let revision = if base { base_revision(input, &rules_of(input, &plan, paths, sources)) } else { String::new() };
    sections_of(input, &plan, paths, sources, &instruction_files(input, &plan, sources), &project_parts(input, &plan, paths), revision)
}

/// `composeSessionSystem` + `seedSessionMessages` (without the reference-files messages, which
/// are conversation rows): the four blocks and the prompt's header fields.
pub fn compose_session_prompt(input: &SessionPromptInput, paths: &PromptPaths, sources: &dyn PromptSources) -> SessionPrompt {
    let plan = Plan::of(input);
    let rules = rules_of(input, &plan, paths, sources);
    let instruction_files = instruction_files(input, &plan, sources);
    let project = project_parts(input, &plan, paths);
    let project_instructions = format_project_instructions(&project);
    let sections = sections_of(input, &plan, paths, sources, &instruction_files, &project, base_revision(input, &rules));
    let role = rules.role;
    let mut shell_environment = match plan.shell {
        Some(calls) => shell_environment_context(calls, input.cwd_startup_entries, input.owner_is_agent, input.session_id, sources),
        None => String::new(),
    };
    if input.owner_is_agent
        && let Some(root) = input.isolated_worktree_root.map(str::trim).filter(|root| !root.is_empty())
    {
        let notice = isolated_worker_notice(root);
        if shell_environment.is_empty() {
            shell_environment = notice;
        } else {
            shell_environment = format!("{shell_environment}\n\n{notice}");
        }
    }
    let environment_tail =
        [shell_environment.as_str(), sections.language.as_str()].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(PART_SEPARATOR);
    let part = |text| if input.owner_is_agent { "" } else { text };
    let slices = Slices {
        skip: input.profile_skip,
        agent_rules: &rules.base,
        meta_context: &sections.meta,
        skill_manifest: input.skill_manifest,
        deferred_tool_manifest: "",
        skip_role_catalog: role.skip_role_catalog,
        skip_persona: role.skip_persona,
        agent: input.agent,
        provider: Some(input.provider),
        workflow_context: &sections.workflow,
        lead_rules: part(role.role_rules.as_str()),
        role_rules: if input.owner_is_agent { &role.role_rules } else { "" },
        orchestration_context: part(input.orchestration_context),
        agent_catalog_context: part(input.agent_catalog_context),
        mixy_rules: &role.mixy_rules,
        contact_catalog_context: part(input.contact_catalog_context),
        identity_context: &role.identity_context,
        user_prompt: input.system_prompt,
        instruction_files_context: &instruction_files,
        project_instructions_context: &project_instructions,
        core_memory_context: input.core_memory_context,
        session_start_context: "",
        environment_context: &shell_environment,
        language_context: &sections.language,
    };
    let composed = compose_system_prompt(&slices, sources);
    let some = |text: String| (!text.is_empty()).then_some(text);
    SessionPrompt {
        blocks: SystemBlocks {
            base: some(composed.base_rules),
            stable: some(composed.stable_system_context),
            core: some(composed.session_marker_core),
            env: some(composed.session_environment),
            combined: false,
        },
        environment_tail,
        prompt_identity: prompt_identity(input),
        prompt_settings: sections.record(),
        response_language: sections.response_language.clone(),
        sections,
        profile_revision: String::new(),
        has_project_instructions: !mixdog_js::js_trim(&project_instructions).is_empty(),
    }
}

fn prompt_identity(input: &SessionPromptInput) -> Value {
    let mut identity = Map::new();
    identity.insert("systemPrompt".into(), Value::String(input.system_prompt.to_owned()));
    identity.insert("skipAgentRules".into(), Value::Bool(input.skip_agent_rules));
    let mut skip = Map::new();
    for (key, on) in [("skills", input.profile_skip.skills), ("claudemd", input.profile_skip.claudemd), ("memory", input.profile_skip.memory)] {
        if on {
            skip.insert(key.into(), Value::Bool(true));
        }
    }
    identity.insert("profileSkip".into(), Value::Object(skip));
    identity.insert("agent".into(), input.agent.map_or(Value::Null, |agent| Value::String(agent.to_owned())));
    Value::Object(identity)
}

/// A prompt change: the blocks as they are afterwards and the one header change that lands it
/// (the blocks that differ, plus the header fields the rewrite touches).
#[derive(Debug, Clone, PartialEq)]
pub struct PromptPatch {
    pub blocks: SystemBlocks,
    pub change: HeaderChange,
}

fn merge(mut into: HeaderChange, other: HeaderChange) -> HeaderChange {
    for (key, value) in other.set {
        into.unset.retain(|k| *k != key);
        into.set.insert(key, value);
    }
    for key in other.unset {
        into.set.shift_remove(&key);
        if !into.unset.contains(&key) {
            into.unset.push(key);
        }
    }
    into
}

fn patch_of(blocks: &SystemBlocks, rewrite: PromptRewrite) -> PromptPatch {
    let mut next = blocks.clone();
    if let Some(core) = rewrite.tier3 {
        next.core = Some(core).filter(|core| !core.is_empty());
    }
    if let Some(env) = rewrite.env {
        next.env = Some(env);
    }
    let change = merge(rewrite.change, next.change_from(blocks));
    PromptPatch { blocks: next, change }
}

/// `refreshSessionBp3Environment(session, session.cwd)` for the header's own cwd: the `env`
/// block becomes the `# Session` block followed by the environment tail. A staged workspace
/// re-root keeps the block rooted where it was.
pub fn refresh_environment(header: &Header, blocks: &SystemBlocks) -> PromptPatch {
    route_prompt(header, blocks, false)
}

/// What `updateSessionRoute` does to the prompt (`session-lifecycle.mjs:517-518`): on a changed
/// route a staged re-root is applied first, then the `# Session` block is rebuilt.
pub fn route_prompt(header: &Header, blocks: &SystemBlocks, route_changed: bool) -> PromptPatch {
    let rewrite = route_prompt_refresh(&PromptView { header, tier3: blocks.core.as_deref(), env: blocks.env.as_deref() }, route_changed);
    patch_of(blocks, rewrite)
}

/// `presentedWorkspace(session)` (`prompt-utils.mjs:323`) of a session header: the workspace its
/// system prompt presents, `{cwd, environmentContext, coreMemoryContext, instructionFilesContext}`.
/// A pure read of the `tier3` and `env` blocks and `bp3EnvironmentContext`/`bp3CoreContext`.
pub fn presented_workspace_of(header: &Header) -> Value {
    let blocks = SystemBlocks::from_header(header);
    mixdog_core_session::session::worktree::presented_workspace(&PromptView { header, tier3: blocks.core.as_deref(), env: blocks.env.as_deref() })
}

/// `resetSessionBp3Environment(session)` for a cleared conversation: a staged re-root is applied
/// now (core, environment tail and cwd slices), then the `env` block is the environment tail
/// alone (no `# Session` block) and `sessionStartMetaInjected` is false, so the next ask adds the
/// block again. A session without an `env` block or a tail only gets the re-root, as in Node.
pub fn reset_environment(header: &Header, blocks: &SystemBlocks) -> PromptPatch {
    let mut next = blocks.clone();
    let mut change = HeaderChange::default();
    if pending_workspace_reroot(header).is_some() {
        let rewrite = route_prompt_refresh(&PromptView { header, tier3: blocks.core.as_deref(), env: blocks.env.as_deref() }, true);
        change = rewrite.change;
        // The re-root's own `# Session` refresh is not part of a reset.
        change.set.shift_remove("sessionStartMetaInjected");
        if let Some(core) = rewrite.tier3 {
            next.core = Some(core).filter(|core| !core.is_empty());
        }
    }
    let tail = change.set.get("bp3EnvironmentContext").or_else(|| header.get("bp3EnvironmentContext")).and_then(Value::as_str);
    if blocks.combined {
        // Legacy combined layout: the one `tier3` message is core + environment, no `# Session`
        // block (`resetSessionBp3Environment`, `prompt-utils.mjs:585-590`).
        let core = change.set.get("bp3CoreContext").or_else(|| header.get("bp3CoreContext")).and_then(Value::as_str);
        if let (Some(_), Some(core)) = (&blocks.core, core) {
            let parts = [core, tail.unwrap_or_default()];
            next.core = Some(parts.iter().map(|part| js_trim(part)).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(PART_SEPARATOR));
            if header.get("sessionStartMetaInjected") != Some(&Value::Bool(false)) {
                change.set.insert("sessionStartMetaInjected".into(), Value::Bool(false));
            }
        }
    } else if let (Some(_), Some(tail)) = (&blocks.env, tail) {
        next.env = Some(js_trim(tail).to_owned());
        if header.get("sessionStartMetaInjected") != Some(&Value::Bool(false)) {
            change.set.insert("sessionStartMetaInjected".into(), Value::Bool(false));
        }
    }
    let change = merge(change, next.change_from(blocks));
    PromptPatch { blocks: next, change }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    struct Sources;

    impl PromptSources for Sources {
        fn role_catalog(&self, _: Option<&str>, _: Option<&str>) -> String {
            String::new()
        }
        fn persona_section(&self, _: &str) -> String {
            String::new()
        }
        fn agent_mode_identity_line(&self, agent: &str) -> String {
            format!("You are {agent}.")
        }
        fn shell_name(&self) -> &'static str {
            "Bash"
        }
        fn scratch_dir(&self, id: &str) -> Option<String> {
            (id == "sess_scratch").then(|| "/data/scratch/s.1".into())
        }
        fn shell_tools_line(&self) -> String {
            String::new()
        }
        fn git_line(&self, _: Option<&str>) -> String {
            String::new()
        }
        fn cwd_entries(&self, _: &str) -> String {
            String::new()
        }
        fn instruction_files(&self, config_mode: Option<&Value>, _: Option<&str>) -> String {
            config_mode.and_then(Value::as_str).map_or_else(String::new, |mode| format!("files:{mode}"))
        }
        fn instruction_files_mode(&self, config_mode: Option<&Value>) -> String {
            config_mode.and_then(Value::as_str).map_or_else(String::new, |mode| format!("mode:{mode}"))
        }
        fn system_locale(&self) -> String {
            "en-US".into()
        }
    }

    fn compose(input: &SessionPromptInput) -> SessionPrompt {
        let paths =
            PromptPaths { plugin_root: Path::new("/no-rules"), data_dir: Path::new("/no-data"), files: &mixdog_core_prompt::prompt::source_files::LiveFiles };
        compose_session_prompt(input, &paths, &Sources)
    }

    #[test]
    fn a_lead_session_without_rules_carries_its_sections_identity_and_environment() {
        let config = json!({ "instructionFiles": "all" });
        let input = SessionPromptInput {
            session_id: "s1",
            provider: "openai",
            model: "m",
            skip_agent_rules: true,
            cwd: Some("/work"),
            cwd_startup_entries: Some("- listing"),
            config: Some(&config),
            workflow_context: "wf",
            orchestration_context: "orch",
            orchestration_mode: "auto",
            core_memory_context: "mem",
            skill_manifest: "skills",
            system_prompt: "be brief",
            profile_skip: ProfileSkip { memory: true, ..ProfileSkip::default() },
            ..SessionPromptInput::default()
        };
        let prompt = compose(&input);
        let environment = "- Relative paths and shell commands resolve in the active Project shown by Session Cwd.\n\
                           - Shell: Bash; use its syntax.\n\
                           - listing";
        assert_eq!(prompt.environment_tail, environment);
        assert_eq!(prompt.blocks.env.as_deref(), Some(environment));
        assert_eq!(prompt.blocks.base.as_deref(), Some("wf"));
        let core = prompt.blocks.core.as_deref().unwrap();
        assert!(core.contains("orch") && core.contains("be brief") && core.contains("files:all") && !core.contains("mem"), "{core}");
        assert_eq!(prompt.prompt_identity, json!({ "systemPrompt": "be brief", "skipAgentRules": true, "profileSkip": { "memory": true }, "agent": null }));
        let sections = &prompt.sections;
        assert_eq!(
            (sections.workflow.as_str(), sections.orchestration.as_str(), sections.orchestration_mode.as_str(), sections.skills.as_str()),
            ("wf", "orch", "auto", "skills")
        );
        assert_eq!((sections.instruction_files.as_str(), sections.instruction_files_mode.as_str()), ("files:all", "mode:all"));
        assert_eq!((sections.core_memory.as_str(), sections.meta.as_str(), sections.language.as_str()), ("", "", ""));
        assert_eq!(prompt.response_language, Value::Null);
        assert_eq!(prompt.prompt_settings, sections.record());
    }

    #[test]
    #[allow(clippy::disallowed_methods, reason = "test setup writes temporary fixture files")]
    fn role_order_in_harness_meta_reorders_lead_slices_and_snapshot_has_no_gap() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src");
        let data = dir.path().join("data");
        std::fs::create_dir_all(data.join("rules/lead")).unwrap();
        std::fs::write(data.join("rules/lead/identity.md"), "Custom Lead Identity.\n").unwrap();
        std::fs::write(data.join("harness.json"), r#"{"order":{"role":["lead","lead-identity"]}}"#).unwrap();
        let input = SessionPromptInput { session_id: "s1", provider: "openai", model: "m", ..SessionPromptInput::default() };

        let tokens = mixdog_rt::testing::tokens();
        let (snapshot, gap) = tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
            mixdog_rt::LaneToken::submit(tokens.interactive_io, &mixdog_rt::CancellationToken::new(), {
                let (plugin, data) = (plugin.clone(), data.clone());
                move |lane| {
                    let reads = mixdog_core_prompt::prompt::source_files::FileReads::new(lane);
                    let input = SessionPromptInput { session_id: "s1", provider: "openai", model: "m", ..SessionPromptInput::default() };
                    read_session_prompt_files(&input, &PromptPaths { plugin_root: &plugin, data_dir: &data, files: &reads });
                    let snap = reads.snapshot();
                    let composed = compose_session_prompt(&input, &PromptPaths { plugin_root: &plugin, data_dir: &data, files: &snap }, &Sources);
                    let gap = snap.gap().map(str::to_owned);
                    (composed, gap)
                }
            })
            .unwrap()
            .await
            .unwrap()
        });
        assert_eq!(gap, None);
        let base = snapshot.blocks.base.as_deref().unwrap();
        let pos_id = base.find("Custom Lead Identity.").expect("overridden identity");
        let pos_lead = base.find("# Working With the User").expect("lead block");
        assert!(pos_lead < pos_id, "role order honored: {base}");
        assert!(!base.contains("# Progress and Reports"), "no separate progress block: {base}");
        let live = compose_session_prompt(
            &input,
            &PromptPaths { plugin_root: &plugin, data_dir: &data, files: &mixdog_core_prompt::prompt::source_files::LiveFiles },
            &Sources,
        );
        assert_eq!(snapshot, live);
    }

    /// The parts of a prompt in the order they are sent, a heading each; the instruction files and the shell facts by their first line.
    fn parts_of(prompt: &SessionPrompt) -> Vec<String> {
        let texts = prompt.blocks.node_messages();
        let lines = texts.iter().filter_map(|message| message["content"].as_str()).flat_map(str::lines);
        lines
            .filter_map(|line| {
                line.strip_prefix("# ").or_else(|| Some(line).filter(|line| line.starts_with("files:"))).or(line.starts_with("- Shell").then_some("env"))
            })
            .map(|part| part.split(':').next().unwrap_or_default().to_owned())
            .collect()
    }

    #[test]
    #[allow(clippy::disallowed_methods, reason = "test setup writes temporary fixture files")]
    fn the_default_order_of_every_kind_of_prompt_and_a_users_own_over_it() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src");
        std::fs::create_dir_all(dir.path().join("projects")).unwrap();
        std::fs::write(dir.path().join("projects/common.md"), "Common rule.\n").unwrap();
        let (no_patch, no_edit) = (["apply_patch".to_owned()], ["edit".to_owned()]);
        let headless = ["read", "edit", "todo", "web_search", "Skill"].map(str::to_owned);
        let config = json!({ "instructionFiles": "all", "profile": { "language": "en" } });
        let lead = SessionPromptInput {
            session_id: "s1",
            provider: "anthropic",
            model: "claude-sonnet-4-5",
            rule_omit_tools: &no_patch,
            cwd: Some("/work"),
            cwd_startup_entries: Some("- listing"),
            config: Some(&config),
            workflow_context: "# Active Workflow: W",
            orchestration_context: "# Orchestration Mode",
            agent_catalog_context: "# Available Agents",
            skill_manifest: "# available-skills",
            system_prompt: "# Caller",
            core_memory_context: "- likes tabs",
            ..SessionPromptInput::default()
        };
        let gpt = SessionPromptInput { provider: "openai-oauth", model: "gpt-5.5", rule_omit_tools: &no_edit, ..lead };
        let solo = SessionPromptInput { allow_tools: Some(&headless), orchestration_context: "", agent_catalog_context: "", ..lead };
        let worker = SessionPromptInput { owner_is_agent: true, agent: Some("worker"), ..lead };
        let bot = SessionPromptInput { agent_mode: true, agent: Some("helper"), contact_catalog_context: "# Bots", ..lead };
        let mixy = SessionPromptInput { agent: Some(MIXY_AGENT_ID), ..bot };

        let front = "Identity, Active Workflow, Working With the User";
        let rules = |edit: &str| {
            format!(
                "Tool Workflow, Destructive Actions, Implementation, Editing, {edit} Authoring, Verification, Delivery, Tool Calls, Exploration, Explore Calls, \
                 Explore Scope, Execution, Research, Plan, Skills, Agents, Worktrees, Showing Visuals, Recall, Memory"
            )
        };
        let edit = rules("Edit");
        let users = "Caller, files, Project Instructions, Core Memory, env";
        let style = "Output Style, available-skills";
        let delegation = "Orchestration Mode, Available Agents";
        let sent = |input: &SessionPromptInput| {
            let paths = PromptPaths { plugin_root: &plugin, data_dir: dir.path(), files: &mixdog_core_prompt::prompt::source_files::LiveFiles };
            parts_of(&compose_session_prompt(input, &paths, &Sources)).join(", ")
        };
        let few = "Tool Workflow, Destructive Actions, Implementation, Editing, Edit Authoring, Verification, Delivery, Tool Calls, Exploration, Execution, \
                   Research, Plan, Skills";
        for (who, input, expected) in [
            ("lead", &lead, format!("{front}, {edit}, {style}, {delegation}, {users}, Language")),
            ("gpt", &gpt, format!("{front}, {}, {style}, {delegation}, {users}, Language", rules("Patch"))),
            ("headless", &solo, format!("{front}, {few}, {style}, {users}, Language")),
            ("sub-agent", &worker, format!("{edit}, available-skills, Agent, {users}")),
            ("bot", &bot, format!("{front}, {edit}, Bot Mode, available-skills, {delegation}, Bots, Caller, Core Memory, env, Language")),
            ("mixy", &mixy, format!("{front}, Your Role, {edit}, Bot Mode, available-skills, {delegation}, Bots, Caller, Core Memory, env, Language")),
        ] {
            assert_eq!(sent(input), expected, "{who}");
        }

        std::fs::write(dir.path().join("harness.json"), r#"{"order":{"shared":["72-memory","05-tool-calls"],"role":["lead","lead-identity"]}}"#).unwrap();
        let rest = edit.replace(", Tool Calls", "").replace(", Memory", "");
        let front = "Working With the User, Active Workflow, Identity";
        assert_eq!(sent(&lead), format!("{front}, Memory, Tool Calls, {rest}, {style}, {delegation}, {users}, Language"));
        assert_eq!(sent(&worker), format!("Memory, Tool Calls, {rest}, available-skills, Agent, {users}"));
    }

    /// The prewarm reads a user's own system rules, so the snapshot a turn composes from has no gap and carries them.
    #[test]
    #[allow(clippy::disallowed_methods, reason = "test setup writes temporary fixture files")]
    fn custom_system_rules_are_prewarmed_into_the_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src");
        let data = dir.path().join("data");
        std::fs::create_dir_all(data.join("rules/shared")).unwrap();
        std::fs::write(data.join("rules/shared/user-house-style.md"), "---\nlabel: House style\n---\n\nUse the house style everywhere.\n").unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let (snapshot, gap) = tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
            mixdog_rt::LaneToken::submit(tokens.interactive_io, &mixdog_rt::CancellationToken::new(), {
                let (plugin, data) = (plugin.clone(), data.clone());
                move |lane| {
                    let reads = mixdog_core_prompt::prompt::source_files::FileReads::new(lane);
                    let input = SessionPromptInput { session_id: "s1", provider: "openai", model: "m", ..SessionPromptInput::default() };
                    read_session_prompt_files(&input, &PromptPaths { plugin_root: &plugin, data_dir: &data, files: &reads });
                    let snap = reads.snapshot();
                    let composed = compose_session_prompt(&input, &PromptPaths { plugin_root: &plugin, data_dir: &data, files: &snap }, &Sources);
                    (composed, snap.gap().map(str::to_owned))
                }
            })
            .unwrap()
            .await
            .unwrap()
        });
        assert_eq!(gap, None);
        let base = snapshot.blocks.base.as_deref().unwrap();
        assert!(base.contains("Use the house style everywhere."), "{base}");
        assert!(!base.contains("label: House style"), "{base}");
        let input = SessionPromptInput { session_id: "s1", provider: "openai", model: "m", ..SessionPromptInput::default() };
        let live = compose_session_prompt(
            &input,
            &PromptPaths { plugin_root: &plugin, data_dir: &data, files: &mixdog_core_prompt::prompt::source_files::LiveFiles },
            &Sources,
        );
        assert_eq!(snapshot, live);
    }

    #[test]
    #[allow(clippy::disallowed_methods, reason = "test setup writes temporary fixture files")]
    fn project_instructions_inject_in_order_skip_bots_and_have_no_snapshot_gap() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src");
        let data = dir.path().join("data");
        let repo = dir.path().join("repo").join("sub");
        std::fs::create_dir_all(data.join("projects")).unwrap();
        std::fs::create_dir_all(dir.path().join("repo/.mixdog")).unwrap();
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(dir.path().join("repo/.mixdog/project.id"), "acme\n").unwrap();
        std::fs::write(data.join("projects/common.md"), "Common rule.\n").unwrap();
        std::fs::write(data.join("projects/acme.md"), "---\nid: acme\nlabel: Acme\n---\n\nAcme rule.\n").unwrap();
        let config = serde_json::json!({ "instructionFiles": "all" });
        let cwd = repo.to_string_lossy().into_owned();

        let run = |agent_mode: bool, tool_free_role: bool| {
            let tokens = mixdog_rt::testing::tokens();
            tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
                mixdog_rt::LaneToken::submit(tokens.interactive_io, &mixdog_rt::CancellationToken::new(), {
                    let (plugin, data, cwd, config) = (plugin.clone(), data.clone(), cwd.clone(), config.clone());
                    move |lane| {
                        let input = SessionPromptInput {
                            session_id: "s1",
                            provider: "openai",
                            model: "m",
                            agent_mode,
                            tool_free_role,
                            cwd: Some(&cwd),
                            config: Some(&config),
                            core_memory_context: "core mem",
                            ..SessionPromptInput::default()
                        };
                        let reads = mixdog_core_prompt::prompt::source_files::FileReads::new(lane);
                        read_session_prompt_files(&input, &PromptPaths { plugin_root: &plugin, data_dir: &data, files: &reads });
                        let snap = reads.snapshot();
                        let composed = compose_session_prompt(&input, &PromptPaths { plugin_root: &plugin, data_dir: &data, files: &snap }, &Sources);
                        let live = compose_session_prompt(
                            &input,
                            &PromptPaths { plugin_root: &plugin, data_dir: &data, files: &mixdog_core_prompt::prompt::source_files::LiveFiles },
                            &Sources,
                        );
                        assert_eq!(snap.gap(), None);
                        assert_eq!(composed, live);
                        composed
                    }
                })
                .unwrap()
                .await
                .unwrap()
            })
        };

        let coding = run(false, false);
        assert!(coding.has_project_instructions);
        let mut hdr = Header::new();
        coding.write(&mut hdr);
        assert_eq!(hdr.get("bp3HasProjectInstructions"), Some(&Value::Bool(true)));
        let core = coding.blocks.core.as_deref().unwrap();
        let p_files = core.find("files:all").expect("instruction files");
        let p_common = core.find("Common rule.").expect("common project instruction");
        let p_acme = core.find("Acme rule.").expect("acme project instruction");
        let p_mem = core.find("# Core Memory").expect("core memory");
        assert!(p_files < p_common && p_common < p_acme && p_acme < p_mem, "order: {core}");

        // Bots and tool-free roles skip project instructions.
        for excluded in [run(true, false), run(false, true)] {
            assert!(!excluded.has_project_instructions);
            excluded.write(&mut hdr);
            assert!(hdr.get("bp3HasProjectInstructions").is_none());
            let text = excluded.blocks.core.as_deref().unwrap_or_default();
            assert!(!text.contains("Common rule."), "{text}");
            assert!(!text.contains("Acme rule."), "{text}");
        }

        // `disabledBlocks` suppresses individual project instructions.
        std::fs::write(data.join("harness.json"), r#"{"disabledBlocks":["project/common"]}"#).unwrap();
        let filtered = run(false, false);
        let text = filtered.blocks.core.as_deref().unwrap();
        assert!(!text.contains("Common rule."), "{text}");
        assert!(text.contains("Acme rule."), "{text}");

        std::fs::write(data.join("harness.json"), r#"{"disabledBlocks":["project/acme"]}"#).unwrap();
        let filtered_proj = run(false, false);
        let text = filtered_proj.blocks.core.as_deref().unwrap();
        assert!(text.contains("Common rule."), "{text}");
        assert!(!text.contains("Acme rule."), "{text}");

        // An unreadable child `.mixdog/project.id` (e.g. a directory) stops the walk as COMMON
        // without inheriting the parent marker or leaving a snapshot gap.
        std::fs::remove_file(data.join("harness.json")).unwrap();
        let nested = repo.join("inner");
        std::fs::create_dir_all(nested.join(".mixdog/project.id")).unwrap();
        let nested_cwd = nested.to_string_lossy().into_owned();
        let tokens = mixdog_rt::testing::tokens();
        let nested_prompt = tokio::runtime::Builder::new_current_thread().build().unwrap().block_on(async {
            mixdog_rt::LaneToken::submit(tokens.interactive_io, &mixdog_rt::CancellationToken::new(), {
                let (plugin, data, nested_cwd, config) = (plugin.clone(), data.clone(), nested_cwd.clone(), config.clone());
                move |lane| {
                    let input = SessionPromptInput {
                        session_id: "s1",
                        provider: "openai",
                        model: "m",
                        cwd: Some(&nested_cwd),
                        config: Some(&config),
                        ..SessionPromptInput::default()
                    };
                    let reads = mixdog_core_prompt::prompt::source_files::FileReads::new(lane);
                    read_session_prompt_files(&input, &PromptPaths { plugin_root: &plugin, data_dir: &data, files: &reads });
                    let snap = reads.snapshot();
                    let composed = compose_session_prompt(&input, &PromptPaths { plugin_root: &plugin, data_dir: &data, files: &snap }, &Sources);
                    assert_eq!(snap.gap(), None);
                    composed
                }
            })
            .unwrap()
            .await
            .unwrap()
        });
        let nested_core = nested_prompt.blocks.core.as_deref().unwrap();
        assert!(nested_core.contains("Common rule."), "{nested_core}");
        assert!(!nested_core.contains("Acme rule."), "unreadable child marker must not inherit parent: {nested_core}");
    }
}
