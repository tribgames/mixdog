//! The four blocks from their slices.
//!
//! BP1 `baseRules`, BP2 `stableSystemContext`, BP3 `sessionMarkerCore`, and the volatile
//! `sessionEnvironment`. An absent slice is the empty string.
//!
//! [`compose_system_prompt`] is the default order of the whole prompt; that of the shared rules inside `agent_rules` is
//! `mixdog_core_config::config::harness::SHARED_RULE_ORDER`.

use mixdog_js::js_trim;

use super::sources::PromptSources;

pub const PART_SEPARATOR: &str = "\n\n---\n\n";
/// Heading marking user-authored harness project instructions inside BP3 `core` (after
/// `# Instruction Files`, before `# Core Memory`), so workspace re-root preserves it.
pub const PROJECT_INSTRUCTIONS_HEADING: &str = "# Project Instructions";

/// `profile.skip`: buckets a profile leaves out.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProfileSkip {
    pub skills: bool,
    pub claudemd: bool,
    pub memory: bool,
}

/// The options of `composeSystemPrompt`.
#[derive(Debug, Clone, Copy, Default)]
pub struct Slices<'a> {
    pub skip: ProfileSkip,
    pub agent_rules: &'a str,
    pub meta_context: &'a str,
    pub skill_manifest: &'a str,
    pub deferred_tool_manifest: &'a str,
    pub skip_role_catalog: bool,
    pub skip_persona: bool,
    pub agent: Option<&'a str>,
    pub provider: Option<&'a str>,
    pub workflow_context: &'a str,
    /// `LEAD.md`; empty for a sub-agent.
    pub lead_rules: &'a str,
    /// A sub-agent's `AGENT.md`.
    pub role_rules: &'a str,
    pub orchestration_context: &'a str,
    pub agent_catalog_context: &'a str,
    pub mixy_rules: &'a str,
    pub contact_catalog_context: &'a str,
    pub identity_context: &'a str,
    pub user_prompt: &'a str,
    pub instruction_files_context: &'a str,
    pub project_instructions_context: &'a str,
    pub core_memory_context: &'a str,
    pub session_start_context: &'a str,
    pub environment_context: &'a str,
    pub language_context: &'a str,
}

/// What `composeSystemPrompt` returns (`sessionMarker`, the combined legacy string, is not kept).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Composed {
    pub base_rules: String,
    pub stable_system_context: String,
    pub session_marker_core: String,
    pub session_environment: String,
}

/// `trimmedPromptSlice`.
fn trimmed(value: &str) -> &str {
    js_trim(value)
}

/// `joinPromptSlices`: `filter(Boolean)` drops only the empty strings.
fn join(parts: &[&str]) -> String {
    parts.iter().copied().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(PART_SEPARATOR)
}

/// The role text `composeSystemPrompt` asks the sources for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoleSource<'a> {
    None,
    /// `role_catalog(agent, provider)`.
    Catalog(Option<&'a str>, Option<&'a str>),
}

/// Which role text the slices ask for; Mixy (`lead`) has none, her way of working is her role file.
pub fn role_source<'a>(skip_role_catalog: bool, agent: Option<&'a str>, provider: Option<&'a str>) -> RoleSource<'a> {
    if skip_role_catalog || agent == Some("lead") {
        RoleSource::None
    } else {
        RoleSource::Catalog(agent.filter(|a| !a.is_empty()), provider.filter(|p| !p.is_empty()))
    }
}

/// The agent whose persona the slices ask for.
pub fn persona_agent(skip_persona: bool, agent: Option<&str>) -> Option<&str> {
    agent.filter(|a| !a.is_empty() && !skip_persona)
}

pub fn compose_system_prompt(slices: &Slices, sources: &dyn PromptSources) -> Composed {
    let base = join(&[slices.identity_context, trimmed(slices.workflow_context), slices.lead_rules, slices.mixy_rules, slices.agent_rules]);
    let stable =
        join(&[trimmed(slices.meta_context), if slices.skip.skills { "" } else { trimmed(slices.skill_manifest) }, trimmed(slices.deferred_tool_manifest)]);

    let role_instructions = match role_source(slices.skip_role_catalog, slices.agent, slices.provider) {
        RoleSource::None => String::new(),
        RoleSource::Catalog(agent, provider) => sources.role_catalog(agent, provider),
    };
    let persona = persona_agent(slices.skip_persona, slices.agent).map(|agent| sources.persona_section(agent)).unwrap_or_default();
    let memory = if slices.skip.memory { "" } else { trimmed(slices.core_memory_context) };
    let instruction_files = if slices.skip.claudemd { "" } else { trimmed(slices.instruction_files_context) };
    let project_instructions = trimmed(slices.project_instructions_context);
    let project_block = if project_instructions.is_empty() {
        String::new()
    } else if project_instructions.strip_prefix(PROJECT_INSTRUCTIONS_HEADING).is_some_and(|rest| rest.is_empty() || rest.starts_with('\n')) {
        project_instructions.to_owned()
    } else {
        format!("{PROJECT_INSTRUCTIONS_HEADING}\n\n{project_instructions}")
    };
    let memory_block = if memory.is_empty() { String::new() } else { format!("# Core Memory\n{memory}") };
    let core = join(&[
        slices.role_rules,
        trimmed(slices.orchestration_context),
        trimmed(slices.agent_catalog_context),
        trimmed(slices.contact_catalog_context),
        slices.user_prompt,
        &role_instructions,
        &persona,
        instruction_files,
        &project_block,
        &memory_block,
    ]);
    let environment = join(&[trimmed(slices.session_start_context), trimmed(slices.environment_context), trimmed(slices.language_context)]);
    Composed { base_rules: base, stable_system_context: stable, session_marker_core: core, session_environment: environment }
}
