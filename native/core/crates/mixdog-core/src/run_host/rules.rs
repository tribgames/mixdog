use std::path::Path;
use std::path::PathBuf;
use std::sync::LazyLock;

use mixdog_agent::explorer::EXPLORER_MAX_TOOL_ROUNDS;
use mixdog_agent::tail_rules::TailContext;
use mixdog_agent::tail_rules::TailLanguage;
use mixdog_agent::tail_rules::TailRole;
use mixdog_agent::tail_rules::format_tail_reminders;
use mixdog_agent::tail_rules::match_owned_tail_reminders;
use mixdog_core_config::config::harness::COMMON_PROJECT_ID;
use mixdog_core_config::config::harness::HarnessMeta;
use mixdog_core_config::config::harness::apply_block_order;
use mixdog_core_config::config::harness::harness_meta_path;
use mixdog_core_config::config::harness::parse_harness_meta;
use mixdog_core_config::config::harness::parse_project_instruction;
use mixdog_core_config::config::harness::project_instruction_path;
use mixdog_core_config::config::harness::project_instruction_slug;
use mixdog_core_config::config::hidden_agents::hidden_agents;
use mixdog_core_domains::domains::instructions::decode_file;
use mixdog_core_prompt::prompt::compose::PART_SEPARATOR;
use mixdog_core_prompt::prompt::compose::PROJECT_INSTRUCTIONS_HEADING;
use mixdog_core_prompt::prompt::source_files::LiveFiles;
use mixdog_core_prompt::prompt::source_files::PromptFiles;
use mixdog_js::{JsRegex, js_trim};
use mixdog_services::memory::project::MarkerRead;
use mixdog_services::memory::project::resolve_project_id_with;
use mixdog_store::agent_mode::session_mode_of;
use serde_json::Value;
use serde_json::json;

use super::rules_lead::LeadPaths;
use super::rules_lead::build_lead_language;
use super::rules_lead::build_lead_meta_content;
use super::tool_pool::model_surface::workflow_disallows_agent_tool;
use super::tool_surface::unused_model_edit_tool_name;
use super::workflow_surface::denials::extend_with_harness_disabled;
static FRONTMATTER: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^---[ \t]*\r?\n([\s\S]*?)\r?\n---[ \t]*(?:\r?\n|$)", ""));
static FRONTMATTER_STRIP: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^---[ \t]*\r?\n[\s\S]*?\r?\n---[ \t]*(?:\r?\n|$)", ""));
static LINE_BREAK: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\r?\n", ""));
static TOOL_MARKER: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^[ \t]*<!--[ \t]*tools:[ \t]*([^>]*?)[ \t]*-->[ \t]*$", ""));
static FIRST_NON_SPACE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\S", ""));
static TRAILING_BLANKS: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"[ \t]+\n", "g"));
static BLANK_RUNS: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\n{3,}", "g"));
pub(super) static KEY_VALUE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^([A-Za-z0-9_-]+):\s*(.*?)\s*$", ""));
pub(super) static QUOTE_EDGES: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r#"^['"]|['"]$"#, "g"));
/// `readOptional`: the trimmed file, `""` when it cannot be read.
pub(super) fn read_optional(files: &dyn PromptFiles, path: &Path) -> String {
    files.read(path).map(|bytes| js_trim(&String::from_utf8_lossy(&bytes)).to_owned()).unwrap_or_default()
}

/// The file names of `dir` that are valid UTF-8, in listing order; `None` when the directory is unreadable.
pub(super) fn file_names(files: &dyn PromptFiles, dir: &Path) -> Option<Vec<String>> {
    Some(files.entries(dir)?.into_iter().filter_map(|e| e.name.into_string().ok()).collect())
}

/// The `.md` file names of `dir`, sorted; `None` when the directory is unreadable.
fn markdown_names(files: &dyn PromptFiles, dir: &Path) -> Option<Vec<String>> {
    let mut names: Vec<String> = file_names(files, dir)?.into_iter().filter(|n| n.ends_with(".md")).collect();
    names.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    Some(names)
}

const LEAD_REL: &str = "lead/LEAD.md";
const LEAD_IDENTITY_REL: &str = "lead/identity.md";
const LEAD_PROGRESS_REL: &str = "lead/progress.md";
const AGENT_MODE_REL: &str = "agent-mode/AGENT_MODE.md";
const AGENT_MODE_PROGRESS_REL: &str = "agent-mode/progress.md";
const MIXY_REL: &str = "agent-mode/MIXY.md";
const AGENT_REL: &str = "agent/AGENT.md";
const EXPLORER_REL: &str = "agent/EXPLORER.md";

/// Reads `data_dir/harness.json` through `files`, returning defaults when absent or invalid.
pub fn read_harness_meta_files(files: &dyn PromptFiles, data_dir: &Path) -> HarnessMeta {
    files.read(&harness_meta_path(data_dir)).map(|bytes| parse_harness_meta(&bytes)).unwrap_or_default()
}

/// Captures both user override and shipped rule paths in `files` so snapshot assembly has no gap.
fn prewarm_overlay(files: &dyn PromptFiles, plugin_root: &Path, data_dir: &Path, rel: &Path) {
    files.read(&data_dir.join("rules").join(rel));
    files.read(&plugin_root.join("rules").join(rel));
}

/// Reads `data_dir/rules/<rel>` when present and valid, falling back to `plugin_root/rules/<rel>`.
fn read_overlay_optional(files: &dyn PromptFiles, plugin_root: &Path, data_dir: Option<&Path>, rel: &Path) -> String {
    if let Some(data_dir) = data_dir
        && let Some(bytes) = files.read(&data_dir.join("rules").join(rel))
        && let Ok(text) = decode_file(&bytes)
    {
        let trimmed = js_trim(&text.replace("\r\n", "\n")).to_owned();
        if !trimmed.is_empty() {
            return trimmed;
        }
    }
    read_optional(files, &plugin_root.join("rules").join(rel))
}

fn heading_or_fallback(text: &str, fallback: &str) -> String {
    for line in split_lines(text) {
        if let Some(title) = line.strip_prefix("# ") {
            let title = js_trim(title);
            if !title.is_empty() {
                return title.to_owned();
            }
        }
    }
    fallback.to_owned()
}

/// Reads, through `files`, `harness.json` and the shipped/user rule files [`build_base_rules`] asks for.
pub fn read_base_rule_files(files: &dyn PromptFiles, plugin_root: &Path, data_dir: &Path) {
    files.read(&harness_meta_path(data_dir));
    let rules = plugin_root.join("rules");
    for sub in ["shared", "routes"] {
        let dir = rules.join(sub);
        for name in markdown_names(files, &dir).unwrap_or_default() {
            prewarm_overlay(files, plugin_root, data_dir, &Path::new(sub).join(name));
        }
    }
}

/// Reads, through `files`, `harness.json` and the shipped/user role files a session asks for.
pub fn read_role_rule_files(files: &dyn PromptFiles, plugin_root: &Path, data_dir: &Path, owner_is_agent: bool, agent_mode: bool, mixy: bool) {
    files.read(&harness_meta_path(data_dir));
    if owner_is_agent {
        prewarm_overlay(files, plugin_root, data_dir, Path::new(AGENT_REL));
    } else {
        for rel in [LEAD_REL, LEAD_IDENTITY_REL, LEAD_PROGRESS_REL, AGENT_MODE_PROGRESS_REL] {
            prewarm_overlay(files, plugin_root, data_dir, Path::new(rel));
        }
    }
    if agent_mode {
        prewarm_overlay(files, plugin_root, data_dir, Path::new(AGENT_MODE_REL));
        if mixy {
            prewarm_overlay(files, plugin_root, data_dir, Path::new(MIXY_REL));
        }
    }
}

/// The shipped file [`build_lead_role_content`] reads for `LeadPart::Common`.
pub fn lead_role_file(plugin_root: &Path) -> PathBuf {
    plugin_root.join("rules").join(LEAD_REL)
}

/// The shipped file [`build_lead_role_content`] reads for `LeadPart::Identity`.
pub fn lead_identity_file(plugin_root: &Path) -> PathBuf {
    plugin_root.join("rules").join(LEAD_IDENTITY_REL)
}

/// The shipped file [`build_lead_role_content`] reads for `LeadPart::Coding`.
pub fn lead_progress_file(plugin_root: &Path) -> PathBuf {
    plugin_root.join("rules").join(LEAD_PROGRESS_REL)
}

/// The shipped file [`build_lead_role_content`] reads for `LeadPart::Agent`.
pub fn agent_mode_progress_file(plugin_root: &Path) -> PathBuf {
    plugin_root.join("rules").join(AGENT_MODE_PROGRESS_REL)
}

/// The shipped file [`build_agent_mode_content`] reads for `part`; an unknown name reads as `conduct`.
pub fn agent_mode_file(plugin_root: &Path, part: &str) -> PathBuf {
    plugin_root.join("rules").join(if part == "mixy" { MIXY_REL } else { AGENT_MODE_REL })
}

/// The shipped file [`build_agent_role_content`] reads.
pub fn agent_role_file(plugin_root: &Path) -> PathBuf {
    plugin_root.join("rules").join(AGENT_REL)
}

/// Resolves `rules/agent/EXPLORER.md` with user override over the shipped file.
pub fn build_explorer_prompt_template(files: &dyn PromptFiles, plugin_root: &Path, data_dir: Option<&Path>) -> String {
    read_overlay_optional(files, plugin_root, data_dir, Path::new(EXPLORER_REL))
}
/// `stripFrontmatter`.
pub(super) fn strip_frontmatter(markdown: &str) -> String {
    let stripped = match FRONTMATTER_STRIP.find(markdown) {
        Some(range) => &markdown[range.end..],
        None => markdown,
    };
    js_trim(stripped).to_owned()
}

pub(super) fn split_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut from = 0;
    for range in LINE_BREAK.find_iter(text) {
        lines.push(&text[from..range.start]);
        from = range.end;
    }
    lines.push(&text[from..]);
    lines
}

/// `markerTools`: the tools a `<!-- tools: … -->` line names, `None` for any other line.
fn marker_tools(line: &str) -> Option<Vec<String>> {
    let caps = TOOL_MARKER.captures(line)?;
    Some(caps.get(1).unwrap_or_default().split(',').map(|n| js_trim(n).to_lowercase()).filter(|n| !n.is_empty()).collect())
}

/// `lines[start].search(/\S/)`.
fn indent_of(line: &str) -> Option<usize> {
    FIRST_NON_SPACE.find(line).map(|r| r.start)
}

fn marked_block_end(lines: &[&str], start: usize) -> usize {
    let indent = indent_of(lines[start]);
    let mut end = start + 1;
    while end < lines.len() {
        let line = lines[end];
        if js_trim(line).is_empty() || marker_tools(line).is_some() {
            break;
        }
        // `search` answers -1 for a blank line, which the check above already ended on.
        if indent_of(line) <= indent {
            break;
        }
        end += 1;
    }
    end
}

/// `String(name || '').toLowerCase()` over a JSON element.
fn lowered(value: &Value) -> String {
    match value {
        Value::Null | Value::Bool(false) => String::new(),
        Value::String(s) => s.to_lowercase(),
        Value::Number(n) if n.as_f64() == Some(0.0) => String::new(),
        other => mixdog_js::value_to_string(other).to_lowercase(),
    }
}

fn key_set(names: &[String]) -> std::collections::HashSet<String> {
    names.iter().map(|n| n.to_lowercase()).filter(|n| !n.is_empty()).collect()
}

/// `omitToolRoutes`: drops the marked blocks none of whose tools the session may call.
pub fn omit_tool_routes(text: &str, omit_tools: &[String], allow_tools: Option<&[String]>, owner_is_agent: bool) -> String {
    let deny = key_set(omit_tools);
    let allow = allow_tools.map(key_set);
    let permitted = |name: &str| if name == "lead" { !owner_is_agent } else { !deny.contains(name) && allow.as_ref().is_none_or(|a| a.contains(name)) };
    let lines = split_lines(text);
    let mut kept: Vec<&str> = Vec::new();
    let mut index = 0;
    while index < lines.len() {
        let Some(tools) = marker_tools(lines[index]) else {
            kept.push(lines[index]);
            index += 1;
            continue;
        };
        index += 1;
        if index >= lines.len() {
            break;
        }
        let end = marked_block_end(&lines, index);
        if tools.is_empty() || tools.iter().any(|t| permitted(t)) {
            kept.extend_from_slice(&lines[index..end]);
        }
        index = end;
    }
    let joined = kept.join("\n");
    let joined = TRAILING_BLANKS.replace_all_with(&joined, |_| "\n".to_owned());
    let joined = BLANK_RUNS.replace_all_with(&joined, |_| "\n\n".to_owned());
    js_trim(&joined).to_owned()
}

fn shared_rule_entries(files: &dyn PromptFiles, plugin_root: &Path, data_dir: Option<&Path>, meta: &HarnessMeta) -> Vec<(String, String, String)> {
    let dir = plugin_root.join("rules").join("shared");
    let Some(names) = markdown_names(files, &dir) else { return Vec::new() };
    let enabled: Vec<(String, String)> = names
        .into_iter()
        .filter_map(|name| {
            let stem = name.strip_suffix(".md")?.to_owned();
            (!meta.is_block_disabled("shared", &stem)).then_some((stem, name))
        })
        .collect();
    let ordered = apply_block_order(enabled, meta.order.get("shared").map(Vec::as_slice), |(stem, _)| stem.as_str());
    ordered
        .into_iter()
        .filter_map(|(stem, name)| {
            let text = read_overlay_optional(files, plugin_root, data_dir, &Path::new("shared").join(&name));
            if text.is_empty() {
                return None;
            }
            let label = heading_or_fallback(&text, &stem);
            Some((stem, label, text))
        })
        .collect()
}

fn effective_omit(omit_tools: &[String], meta: &HarnessMeta) -> Vec<String> {
    let mut omit = omit_tools.to_vec();
    extend_with_harness_disabled(&mut omit, &meta.disabled_tools);
    omit
}

/// A single resolved project-instruction slice (`common` or `<project-slug>`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectInstructionPart {
    pub id: String,
    pub label: String,
    pub content: String,
}

/// Resolves the active non-common project-instruction slug from `explicit_project_id` or `cwd`
/// (reusing `.mixdog/project.id` lookup through `files`).
pub fn resolve_project_instruction_slug(files: &dyn PromptFiles, explicit_project_id: Option<&str>, cwd: Option<&str>) -> Option<String> {
    if let Some(raw) = explicit_project_id.map(js_trim).filter(|id| !id.is_empty()) {
        return project_instruction_slug(raw).filter(|slug| slug != COMMON_PROJECT_ID);
    }
    let cwd = cwd.map(js_trim).filter(|cwd| !cwd.is_empty())?;
    let id = resolve_project_id_with(Path::new(cwd), |path| {
        if !files.exists(path) {
            MarkerRead::Missing
        } else {
            match files.read(path) {
                Some(bytes) => MarkerRead::Present(bytes),
                None => MarkerRead::Unreadable,
            }
        }
    })?;
    project_instruction_slug(&id).filter(|slug| slug != COMMON_PROJECT_ID)
}

/// Prewarms `harness.json`, `data_dir/projects/common.md`, and the active project's MD into `files`.
pub fn read_project_instruction_files(files: &dyn PromptFiles, data_dir: &Path, explicit_project_id: Option<&str>, cwd: Option<&str>) {
    files.read(&harness_meta_path(data_dir));
    files.read(&project_instruction_path(data_dir, COMMON_PROJECT_ID));
    if let Some(slug) = resolve_project_instruction_slug(files, explicit_project_id, cwd) {
        files.read(&project_instruction_path(data_dir, &slug));
    }
}

fn read_project_instruction_doc(files: &dyn PromptFiles, data_dir: &Path, slug: &str) -> Option<ProjectInstructionPart> {
    let bytes = files.read(&project_instruction_path(data_dir, slug))?;
    let text = decode_file(&bytes).ok()?;
    let spec = parse_project_instruction(&text, slug);
    (!spec.body.is_empty()).then_some(ProjectInstructionPart { id: slug.to_owned(), label: spec.label, content: spec.body })
}

/// Loads enabled, non-empty `common.md` followed by the matching `<project>.md`.
pub fn build_project_instruction_parts(
    files: &dyn PromptFiles,
    data_dir: &Path,
    explicit_project_id: Option<&str>,
    cwd: Option<&str>,
    meta: &HarnessMeta,
) -> Vec<ProjectInstructionPart> {
    let mut parts = Vec::new();
    if !meta.is_block_disabled("project", COMMON_PROJECT_ID)
        && let Some(common) = read_project_instruction_doc(files, data_dir, COMMON_PROJECT_ID)
    {
        parts.push(common);
    }
    if let Some(slug) = resolve_project_instruction_slug(files, explicit_project_id, cwd)
        && !meta.is_block_disabled("project", &slug)
        && let Some(project) = read_project_instruction_doc(files, data_dir, &slug)
    {
        parts.push(project);
    }
    parts
}

/// Joins resolved project-instruction parts for `Slices::project_instructions_context`.
pub fn format_project_instructions(parts: &[ProjectInstructionPart]) -> String {
    parts.iter().map(|part| part.content.as_str()).collect::<Vec<_>>().join("\n\n")
}

/// `buildSharedToolContent`: reads shared rules with user overlay, honoring `HarnessMeta` disable, order, and `disabled_tools`.
pub fn build_shared_tool_content(
    files: &dyn PromptFiles,
    plugin_root: &Path,
    data_dir: Option<&Path>,
    omit_tools: &[String],
    allow_tools: Option<&[String]>,
    owner_is_agent: bool,
) -> String {
    let meta = data_dir.map(|dir| read_harness_meta_files(files, dir)).unwrap_or_default();
    let omit = effective_omit(omit_tools, &meta);
    let combined = shared_rule_entries(files, plugin_root, data_dir, &meta).into_iter().map(|(_, _, text)| text).collect::<Vec<_>>().join("\n\n");
    omit_tool_routes(&combined, &omit, allow_tools, owner_is_agent)
}
/// `parseRouteFrontmatter`: lower-cased keys to raw values.
fn parse_route_frontmatter(markdown: &str) -> Vec<(String, String)> {
    let Some(caps) = FRONTMATTER.captures(markdown) else { return Vec::new() };
    let block = caps.get(1).unwrap_or_default();
    split_lines(block)
        .into_iter()
        .filter_map(|line| {
            let kv = KEY_VALUE.captures(line)?;
            Some((kv.get(1)?.to_lowercase(), kv.get(2).unwrap_or_default().to_owned()))
        })
        .collect()
}

/// `routeList`.
fn route_list(value: Option<&str>) -> Vec<String> {
    value
        .unwrap_or_default()
        .split(',')
        .map(|item| {
            let item = js_trim(item);
            QUOTE_EDGES.replace_all_with(item, |_| String::new()).to_lowercase()
        })
        .filter(|s| !s.is_empty())
        .collect()
}

/// `routePatternMatches`: `*` is any run of characters, the rest is literal.
fn route_pattern_matches(pattern: &str, value: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if parts.len() == 1 {
        return pattern == value;
    }
    let Some(mut rest) = value.strip_prefix(first) else { return false };
    let Some(tail_free) = rest.len().checked_sub(last.len()).filter(|_| rest.ends_with(last)) else { return false };
    rest = &rest[..tail_free];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    true
}

fn route_rules_apply(meta: &[(String, String)], provider: &str, model: &str) -> bool {
    let field = |key: &str| meta.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v.as_str());
    let providers = route_list(field("providers"));
    let models = route_list(field("models"));
    let provider_id = js_trim(provider).to_lowercase();
    let model_id = js_trim(model).to_lowercase();
    let leaf = model_id.rsplit('/').next().unwrap_or_default();
    if !providers.is_empty() && !providers.contains(&provider_id) {
        return false;
    }
    models.is_empty() || models.iter().any(|p| route_pattern_matches(p, &model_id) || route_pattern_matches(p, leaf))
}

/// `buildRouteRulesContent`: the `rules/routes/*.md` files bound to this provider and model.
pub fn build_route_rules_content(
    files: &dyn PromptFiles,
    plugin_root: &Path,
    data_dir: Option<&Path>,
    provider: &str,
    model: &str,
    omit_tools: &[String],
    allow_tools: Option<&[String]>,
) -> String {
    let dir = plugin_root.join("rules").join("routes");
    let mut parts = Vec::new();
    for name in markdown_names(files, &dir).unwrap_or_default() {
        let raw = read_overlay_optional(files, plugin_root, data_dir, &Path::new("routes").join(&name));
        if raw.is_empty() || !route_rules_apply(&parse_route_frontmatter(&raw), provider, model) {
            continue;
        }
        let body = strip_frontmatter(&raw);
        if !body.is_empty() {
            parts.push(body);
        }
    }
    let meta = data_dir.map(|dir| read_harness_meta_files(files, dir)).unwrap_or_default();
    let omit = effective_omit(omit_tools, &meta);
    omit_tool_routes(&parts.join("\n"), &omit, allow_tools, false)
}

/// `_buildBaseRules` (BP1): the shared tool policy, then this route's rules.
pub fn build_base_rules(
    files: &dyn PromptFiles,
    plugin_root: &Path,
    data_dir: Option<&Path>,
    provider: &str,
    model: &str,
    omit_tools: &[String],
    allow_tools: Option<&[String]>,
    owner_is_agent: bool,
) -> String {
    [
        build_shared_tool_content(files, plugin_root, data_dir, omit_tools, allow_tools, owner_is_agent),
        build_route_rules_content(files, plugin_root, data_dir, provider, model, omit_tools, allow_tools),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join("\n\n---\n\n")
}
/// `buildLeadRoleContent`'s `part`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LeadPart {
    Common,
    Identity,
    Coding,
    Agent,
}

/// `buildLeadRoleContent`: reads the split Lead files with user overlay and `HarnessMeta` disable.
pub fn build_lead_role_content(files: &dyn PromptFiles, plugin_root: &Path, data_dir: Option<&Path>, include_lead_brief: bool, part: LeadPart) -> String {
    let (role_id, rel) = match part {
        LeadPart::Common => ("lead", LEAD_REL),
        LeadPart::Identity => ("lead-identity", LEAD_IDENTITY_REL),
        LeadPart::Coding => ("lead-progress", LEAD_PROGRESS_REL),
        LeadPart::Agent => ("bot-progress", AGENT_MODE_PROGRESS_REL),
    };
    let meta = data_dir.map(|dir| read_harness_meta_files(files, dir)).unwrap_or_default();
    if meta.is_block_disabled("role", role_id) {
        return String::new();
    }
    let raw = read_overlay_optional(files, plugin_root, data_dir, Path::new(rel));
    if raw.is_empty() {
        return String::new();
    }
    if part == LeadPart::Identity {
        return raw;
    }
    let mut omit: Vec<String> = if include_lead_brief { Vec::new() } else { vec!["agent".to_owned()] };
    extend_with_harness_disabled(&mut omit, &meta.disabled_tools);
    let body = omit_tool_routes(&raw, &omit, None, false);
    if matches!(part, LeadPart::Coding | LeadPart::Agent) {
        if body.is_empty() { String::new() } else { format!("# Progress and Reports\n\n{body}") }
    } else {
        body
    }
}

/// `buildAgentModeContent`'s `part`; an unknown name reads as `conduct`.
pub fn build_agent_mode_content(
    files: &dyn PromptFiles,
    plugin_root: &Path,
    data_dir: Option<&Path>,
    part: &str,
    omit_tools: &[String],
    allow_tools: Option<&[String]>,
    owner_is_agent: bool,
) -> String {
    let (role_id, rel, heading) = if part == "mixy" { ("mixy", MIXY_REL, "# Your Role\n\n") } else { ("bot", AGENT_MODE_REL, "") };
    let meta = data_dir.map(|dir| read_harness_meta_files(files, dir)).unwrap_or_default();
    if meta.is_block_disabled("role", role_id) {
        return String::new();
    }
    let raw = read_overlay_optional(files, plugin_root, data_dir, Path::new(rel));
    let omit = effective_omit(omit_tools, &meta);
    let body = omit_tool_routes(&raw, &omit, allow_tools, owner_is_agent);
    if body.is_empty() { String::new() } else { format!("{heading}{body}") }
}

/// `buildAgentRoleContent`.
pub fn build_agent_role_content(files: &dyn PromptFiles, plugin_root: &Path, data_dir: Option<&Path>) -> String {
    let meta = data_dir.map(|dir| read_harness_meta_files(files, dir)).unwrap_or_default();
    if meta.is_block_disabled("role", "agent") {
        return String::new();
    }
    read_overlay_optional(files, plugin_root, data_dir, Path::new(AGENT_REL))
}

/// Permutes non-empty named role slices across their occupied slots according to `meta.order["role"]`.
/// Entries with `None` id (such as a bot's own dynamic identity line) remain in place.
pub(crate) fn reorder_role_slices(meta: &HarnessMeta, slots: &mut [(Option<&'static str>, String)]) {
    let Some(role_order) = meta.order.get("role").filter(|order| !order.is_empty()) else {
        return;
    };
    let mut positions = Vec::new();
    let mut active = Vec::new();
    for (index, (id, text)) in slots.iter_mut().enumerate() {
        if let Some(id) = *id
            && !text.is_empty()
        {
            positions.push(index);
            active.push((id, std::mem::take(text)));
        }
    }
    let ordered = apply_block_order(active, Some(role_order.as_slice()), |(id, _)| id);
    for (pos, (_, text)) in positions.into_iter().zip(ordered) {
        slots[pos].1 = text;
    }
}

fn push_section(sections: &mut Vec<Value>, id: String, group: &str, label: String, tier: &str, content: &str) {
    if content.is_empty() {
        return;
    }
    sections.push(json!({
        "id": id,
        "group": group,
        "label": label,
        "tier": tier,
        "content": content,
        "chars": content.chars().count(),
    }));
}

/// Serialized tool definitions for `instructions/previewHarness`, split as the request sends them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HarnessPreviewTools {
    pub immediate: Vec<Value>,
    pub deferred: Vec<Value>,
}

/// Whether `role` is a valid target for `instructions/previewHarness`.
pub fn is_valid_preview_role(role: &str) -> bool {
    matches!(role, "lead" | "bot" | "mixy" | "agent" | "explorer")
}

fn preview_tools_json(tools: Option<&HarnessPreviewTools>) -> Value {
    let (immediate, deferred) = tools.map_or((&[][..], &[][..]), |tools| (tools.immediate.as_slice(), tools.deferred.as_slice()));
    json!({ "immediate": immediate, "deferred": deferred })
}

/// Inputs for [`preview_harness_prompt`].
#[derive(Clone, Copy, Debug, Default)]
pub struct HarnessPreviewOptions<'a> {
    pub role: &'a str,
    pub provider: &'a str,
    pub model: &'a str,
    pub project_id: Option<&'a str>,
    pub config: Option<&'a Value>,
    pub system_locale: Option<&'a str>,
    pub tools: Option<&'a HarnessPreviewTools>,
}

/// Builds a preview payload (`text`, `totalChars`, `blocks`, `sections`, `tailReminders`, `tools`) for `instructions/previewHarness`.
pub fn preview_harness_prompt(files: &dyn PromptFiles, plugin_root: &Path, data_dir: &Path, options: &HarnessPreviewOptions<'_>) -> Result<Value, String> {
    let (role, provider, model) = (options.role, options.provider, options.model);
    if !is_valid_preview_role(role) {
        return Err("role must be one of lead, bot, mixy, agent, explorer".into());
    }
    let project_slug = match options.project_id.map(js_trim).filter(|id| !id.is_empty()) {
        Some(raw) => Some(project_instruction_slug(raw).ok_or_else(|| format!("invalid project id \"{raw}\""))?),
        None => None,
    };
    if role == "explorer" {
        let template = build_explorer_prompt_template(files, plugin_root, Some(data_dir));
        let text = if template.is_empty() {
            mixdog_agent::explorer::system_prompt()
        } else {
            mixdog_agent::explorer::render_system_prompt(&template, EXPLORER_MAX_TOOL_ROUNDS)
        };
        let mut sections = Vec::new();
        push_section(&mut sections, "role/explorer".into(), "role", "Explorer".into(), "core", &text);
        return Ok(json!({
            "role": role,
            "provider": provider,
            "model": model,
            "projectId": project_slug,
            "text": text,
            "totalChars": text.chars().count(),
            "blocks": { "base": "", "stable": "", "core": text, "requestEnd": "" },
            "sections": sections,
            "tailReminders": [],
            "tools": preview_tools_json(options.tools),
        }));
    }
    let owner_is_agent = role == "agent";
    let agent_mode = matches!(role, "bot" | "mixy");
    let mixy = role == "mixy";
    let meta = read_harness_meta_files(files, data_dir);
    let mut omit_tools = Vec::new();
    extend_with_harness_disabled(&mut omit_tools, &meta.disabled_tools);
    let unused_edit = unused_model_edit_tool_name(model);
    if !omit_tools.iter().any(|tool| tool.eq_ignore_ascii_case(unused_edit)) {
        omit_tools.push(unused_edit.to_owned());
    }
    let mut sections = Vec::new();
    let mut shared_parts = Vec::new();
    for (stem, label, raw) in shared_rule_entries(files, plugin_root, Some(data_dir), &meta) {
        let rendered = omit_tool_routes(&raw, &omit_tools, None, owner_is_agent);
        if !rendered.is_empty() {
            push_section(&mut sections, format!("shared/{stem}"), "shared", label, "base", &rendered);
            shared_parts.push(rendered);
        }
    }
    let routes = build_route_rules_content(files, plugin_root, Some(data_dir), provider, model, &omit_tools, None);
    push_section(&mut sections, "routes".into(), "routes", "Route Rules".into(), "base", &routes);
    let shared_joined = shared_parts.join("\n\n");
    let base = [shared_joined.as_str(), routes.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(PART_SEPARATOR);

    let lead_paths = LeadPaths { plugin_root, data_dir, config: options.config, files };
    let stable = if !owner_is_agent {
        let content = build_lead_meta_content(&lead_paths, !agent_mode);
        push_section(&mut sections, "outputStyle/meta".into(), "outputStyle", "Output Style".into(), "stable", &content);
        content
    } else {
        String::new()
    };

    let mut role_slots: Vec<(&'static str, &'static str, String)> = if owner_is_agent {
        vec![("agent", "Agent", build_agent_role_content(files, plugin_root, Some(data_dir)))]
    } else {
        let mut slots = vec![
            ("lead", "Lead", omit_tool_routes(&build_lead_role_content(files, plugin_root, Some(data_dir), true, LeadPart::Common), &omit_tools, None, false)),
            if agent_mode {
                (
                    "bot-progress",
                    "Bot Progress",
                    omit_tool_routes(&build_lead_role_content(files, plugin_root, Some(data_dir), true, LeadPart::Agent), &omit_tools, None, false),
                )
            } else {
                (
                    "lead-progress",
                    "Lead Progress",
                    omit_tool_routes(&build_lead_role_content(files, plugin_root, Some(data_dir), true, LeadPart::Coding), &omit_tools, None, false),
                )
            },
        ];
        if agent_mode {
            slots.push(("bot", "Bot", build_agent_mode_content(files, plugin_root, Some(data_dir), "conduct", &omit_tools, None, false)));
            if mixy {
                slots.push(("mixy", "Mixy", build_agent_mode_content(files, plugin_root, Some(data_dir), "mixy", &omit_tools, None, false)));
            }
        } else {
            let identity = build_lead_role_content(files, plugin_root, Some(data_dir), true, LeadPart::Identity);
            let identity_block = if identity.is_empty() { String::new() } else { format!("# Identity\n\n{identity}") };
            slots.push(("lead-identity", "Lead Identity", identity_block));
        }
        slots
    };
    role_slots = apply_block_order(role_slots, meta.order.get("role").map(Vec::as_slice), |(id, _, _)| id);
    let mut core_parts = Vec::new();
    for (id, label, content) in role_slots {
        if !content.is_empty() {
            push_section(&mut sections, format!("role/{id}"), "role", label.into(), "core", &content);
            core_parts.push(content);
        }
    }
    if !agent_mode {
        let project_parts = build_project_instruction_parts(files, data_dir, project_slug.as_deref(), None, &meta);
        if !project_parts.is_empty() {
            for part in &project_parts {
                push_section(&mut sections, format!("project/{}", part.id), "project", part.label.clone(), "core", &part.content);
            }
            let body = format_project_instructions(&project_parts);
            let block = if body.strip_prefix(PROJECT_INSTRUCTIONS_HEADING).is_some_and(|rest| rest.is_empty() || rest.starts_with('\n')) {
                body
            } else {
                format!("{PROJECT_INSTRUCTIONS_HEADING}\n\n{body}")
            };
            core_parts.push(block);
        }
    }
    let core = core_parts.join(PART_SEPARATOR);

    let tail_role = if owner_is_agent {
        TailRole::Agent
    } else if mixy {
        TailRole::Mixy
    } else if agent_mode {
        TailRole::Bot
    } else {
        TailRole::Lead
    };
    let locale = options.system_locale.filter(|locale| !locale.is_empty()).map(str::to_owned).unwrap_or_else(mixdog_js::default_locale_tag);
    let language = if owner_is_agent { None } else { build_lead_language(&lead_paths, &locale).map(|(id, name)| TailLanguage { id, name }) };
    let tail_ctx = TailContext { provider: provider.to_owned(), language, role: tail_role };
    let tail_rules = super::tail::load_tail_rules_files(files, &plugin_root.join("rules"), data_dir);
    let matched_tail = match_owned_tail_reminders(&tail_ctx, model, &tail_rules);
    for item in &matched_tail {
        push_section(&mut sections, format!("model/{}", item.id), "model", item.label.clone(), "request-end", &item.text);
    }
    let tail_reminders: Vec<Value> = matched_tail.iter().map(|item| json!({ "id": item.id, "label": item.label, "text": item.text })).collect();
    let request_end = format_tail_reminders(&matched_tail).unwrap_or_default();
    let request_end_preview = if request_end.is_empty() { String::new() } else { format!("# Request End\n\n{request_end}") };

    let text = [base.as_str(), stable.as_str(), core.as_str(), request_end_preview.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(PART_SEPARATOR);
    Ok(json!({
        "role": role,
        "provider": provider,
        "model": model,
        "projectId": project_slug,
        "text": text,
        "totalChars": text.chars().count(),
        "blocks": { "base": base, "stable": stable, "core": core, "requestEnd": request_end },
        "sections": sections,
        "tailReminders": tail_reminders,
        "tools": preview_tools_json(options.tools),
    }))
}
/// What `_refreshSessionRuleVariantsForModel` reads from the runtime around the session.
pub trait RulesPolicy: Send + Sync {
    /// `getHiddenAgent(agent)`.
    fn hidden_agent(&self, agent: Option<&str>) -> bool;
    /// `delegationDisabled(session, ownerIsAgent)`.
    fn delegation_disabled(&self, session: &Value, owner_is_agent: bool) -> bool;
}

/// The runtime's [RulesPolicy]: the hidden-agent table (getHiddenAgent) and the workflow the session holds now.
pub struct ConfigRulesPolicy;

impl RulesPolicy for ConfigRulesPolicy {
    fn hidden_agent(&self, agent: Option<&str>) -> bool {
        agent.is_some_and(|agent| hidden_agents().contains(agent))
    }

    /// `!ownerIsAgent && workflowDisallowsAgentTool(source?.workflow, { agentMode: Boolean(source) && isAgentModeSession(source) })`
    /// (`session-tool-surface.mjs:23-28`); a session with no workflow object allows the tool, as `workflowDisallowsAgentTool(undefined)` does.
    fn delegation_disabled(&self, session: &Value, owner_is_agent: bool) -> bool {
        let agent_mode = session.as_object().is_some_and(|header| session_mode_of(header) == "agent");
        !owner_is_agent && session.get("workflow").is_some_and(|workflow| workflow_disallows_agent_tool(workflow, agent_mode))
    }
}

use mixdog_js::truthy_opt as truthy_text;

fn is_agent_owner(session: &Value) -> bool {
    session.as_object().is_some_and(mixdog_store::agent_mode::is_agent_owner)
}

/// `_refreshSessionRuleVariantsForModel`: the BP1 block is identified by its exact previous
/// content (rebuilt from the same inputs) and replaced by the new route's variant; a custom prompt
/// without that block, and a same-variant switch, are left alone. Whether a message was replaced.
pub fn refresh_rule_variants(session: &mut Value, plugin_root: &Path, previous_model: &str, previous_provider: Option<&str>, policy: &dyn RulesPolicy) -> bool {
    let owner_is_agent = is_agent_owner(session);
    let agent = session.get("agent").and_then(Value::as_str).filter(|a| !a.is_empty()).map(str::to_owned);
    let mut deny: Vec<String> = session.get("disallowedTools").and_then(Value::as_array).map_or_else(Vec::new, |d| d.iter().map(lowered).collect());
    if policy.hidden_agent(agent.as_deref()) {
        deny.push("Skill".to_owned());
    }
    if policy.delegation_disabled(session, owner_is_agent) {
        deny.push("agent".to_owned());
    }
    let allow: Option<Vec<String>> = session
        .get("schemaAllowedTools")
        .and_then(Value::as_array)
        .filter(|_| !(owner_is_agent && !policy.hidden_agent(agent.as_deref())))
        .map(|a| a.iter().map(lowered).collect());
    let text = |key: &str| session.get(key).filter(|v| truthy_text(Some(v))).map(mixdog_js::value_to_string).unwrap_or_default();
    let (provider, model) = (text("provider"), text("model"));
    let previous_provider = previous_provider.map_or_else(|| provider.clone(), str::to_owned);
    let omit = |model: &str| -> Vec<String> { deny.iter().cloned().chain(std::iter::once(unused_model_edit_tool_name(model).to_owned())).collect() };
    let previous = build_base_rules(&LiveFiles, plugin_root, None, &previous_provider, previous_model, &omit(previous_model), allow.as_deref(), owner_is_agent);
    let next = build_base_rules(&LiveFiles, plugin_root, None, &provider, &model, &omit(&model), allow.as_deref(), owner_is_agent);
    if previous.is_empty() || previous == next {
        return false;
    }
    let Some(messages) = session.get_mut("messages").and_then(Value::as_array_mut) else { return false };
    let Some(message) = messages.iter_mut().find(|m| {
        m.get("role").and_then(Value::as_str) == Some("system")
            && !truthy_text(m.get("cacheTier"))
            && m.get("content").and_then(Value::as_str) == Some(previous.as_str())
    }) else {
        return false;
    };
    message["content"] = Value::String(next);
    true
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup builds fixture trees")]
mod tests {
    use serde_json::json;

    use super::*;
    /// `delegationDisabled`: a lead whose workflow names no agent has no `agent` tool; an agent-owned session is never asked, and a session with no workflow keeps it.
    #[test]
    fn delegation_is_disabled_by_the_workflow_the_session_holds() {
        let none = json!({ "workflow": { "agentsConfigured": true, "agents": [] } });
        assert!(ConfigRulesPolicy.delegation_disabled(&none, false));
        assert!(!ConfigRulesPolicy.delegation_disabled(&none, true));
        assert!(!ConfigRulesPolicy.delegation_disabled(&json!({ "workflow": { "agentsConfigured": true, "agents": ["a"] } }), false));
        assert!(!ConfigRulesPolicy.delegation_disabled(&json!({}), false));
        // Agent mode with a workflow that delegates to no one.
        let solo = json!({ "sessionMode": "agent", "workflow": { "delegatesAgents": false } });
        assert!(ConfigRulesPolicy.delegation_disabled(&solo, false));
        assert!(!ConfigRulesPolicy.delegation_disabled(&json!({ "sessionMode": "coding", "workflow": { "delegatesAgents": false } }), false));
    }

    #[test]
    fn a_hidden_agent_is_one_the_table_lists() {
        let listed = hidden_agents().into_iter().next().expect("the table lists hidden agents");
        assert!(ConfigRulesPolicy.hidden_agent(Some(&listed)));
        assert!(!ConfigRulesPolicy.hidden_agent(Some("no-such-agent")));
        assert!(!ConfigRulesPolicy.hidden_agent(None));
    }

    /// The bundled worktree rule is marked `<!-- tools: worktree -->`: a marker is judged by what the session may call (its
    /// denials and allowlist), never by what is eager, so a session that holds the deferred `worktree` tool reads it, and one
    /// whose Git feature is off (the tool denied) or whose allowlist leaves it out does not. No rule is marked for `git`.
    #[test]
    fn the_worktree_rule_follows_the_deferred_tools_availability() {
        let plugin_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src");
        let rule = "Separate-branch work goes into a managed worktree";
        let shared = |omit: &[&str], allow: Option<&[&str]>| {
            let omit: Vec<String> = omit.iter().map(|name| (*name).to_owned()).collect();
            let allow: Option<Vec<String>> = allow.map(|names| names.iter().map(|name| (*name).to_owned()).collect());
            build_shared_tool_content(&LiveFiles, &plugin_root, None, &omit, allow.as_deref(), false)
        };
        assert!(shared(&[], None).contains(rule), "a session whose catalog holds worktree reads the rule");
        assert!(shared(&[], Some(&["read", "shell", "worktree"])).contains(rule));
        assert!(!shared(&["worktree"], None).contains(rule), "Git feature off: the tool is denied, the rule goes");
        assert!(!shared(&[], Some(&["read", "shell"])).contains(rule), "an allowlist without worktree drops the rule");
        let raw =
            shared_rule_entries(&LiveFiles, &plugin_root, None, &HarnessMeta::default()).into_iter().map(|(_, _, text)| text).collect::<Vec<_>>().join("\n\n");
        assert!(
            split_lines(&raw).iter().all(|line| marker_tools(line).is_none_or(|tools| !tools.iter().any(|tool| tool == "git"))),
            "no rule is marked for git"
        );
    }

    #[test]
    fn bundled_lead_reads_split_files_for_coding_and_agent_modes() {
        let plugin_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src");
        let identity = build_lead_role_content(&LiveFiles, &plugin_root, None, true, LeadPart::Identity);
        assert_eq!(identity, "You are Mixdog, a coding agent.");
        for include_lead_brief in [true, false] {
            let common = build_lead_role_content(&LiveFiles, &plugin_root, None, include_lead_brief, LeadPart::Common);
            let coding = build_lead_role_content(&LiveFiles, &plugin_root, None, include_lead_brief, LeadPart::Coding);
            let agent = build_lead_role_content(&LiveFiles, &plugin_root, None, include_lead_brief, LeadPart::Agent);

            assert!(!common.is_empty(), "bundled LEAD.md was not read");
            assert!(!common.contains("You are Mixdog, a coding agent."));
            assert!(!common.contains("Before your first tool call"));
            assert!(!common.contains("When a review is due"));

            assert!(coding.starts_with("# Progress and Reports\n\n"));
            assert!(coding.contains("Before your first tool call"));
            assert_eq!(coding.contains("When a review is due"), include_lead_brief);
            assert!(!coding.contains("Answer chat directly."));

            assert!(agent.starts_with("# Progress and Reports\n\n"));
            assert!(agent.contains("Answer chat directly."));
            assert_eq!(agent.contains("Relay agent reports faithfully."), include_lead_brief);
            assert!(!agent.contains("Before your first tool call"));
        }
    }

    #[test]
    fn rules_overlay_and_harness_meta_disable_and_reorder() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = dir.path().join("plugin");
        let data = dir.path().join("data");
        std::fs::create_dir_all(plugin.join("rules/shared")).unwrap();
        std::fs::create_dir_all(plugin.join("rules/lead")).unwrap();
        std::fs::create_dir_all(data.join("rules/shared")).unwrap();
        std::fs::create_dir_all(data.join("rules/lead")).unwrap();
        std::fs::write(plugin.join("rules/shared/01-first.md"), "# First\nShipped first.\n").unwrap();
        std::fs::write(plugin.join("rules/shared/02-second.md"), "# Second\nShipped second.\n").unwrap();
        std::fs::write(plugin.join("rules/shared/03-third.md"), "# Third\nShipped third.\n").unwrap();
        std::fs::write(plugin.join("rules/lead/LEAD.md"), "# Lead\nShipped lead.\n").unwrap();
        std::fs::write(data.join("rules/shared/02-second.md"), "# Second\nUser second.\n").unwrap();
        // Invalid (NUL) override falls back to shipped.
        std::fs::write(data.join("rules/shared/01-first.md"), b"bad\0file").unwrap();
        std::fs::write(data.join("harness.json"), r#"{"disabledBlocks":["shared/03-third","role/lead"],"order":{"shared":["02-second","01-first"]}}"#).unwrap();

        let shared = build_shared_tool_content(&LiveFiles, &plugin, Some(&data), &[], None, false);
        let pos_second = shared.find("User second.").expect("user override applied");
        let pos_first = shared.find("Shipped first.").expect("invalid override fell back to shipped");
        assert!(pos_second < pos_first, "order honored: {shared}");
        assert!(!shared.contains("Third"), "disabled block omitted: {shared}");
        assert!(build_lead_role_content(&LiveFiles, &plugin, Some(&data), true, LeadPart::Common).is_empty());
    }

    #[test]
    fn preview_harness_prompt_applies_disabled_tools_project_and_tail_reminders() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src");
        let data = dir.path().join("data");
        std::fs::create_dir_all(data.join("projects")).unwrap();
        std::fs::create_dir_all(data.join("rules/models")).unwrap();
        std::fs::write(data.join("projects/common.md"), "Common project instruction.\n").unwrap();
        std::fs::write(data.join("projects/demo.md"), "---\nid: demo\nlabel: Demo Repo\n---\n\nDemo project instruction.\n").unwrap();
        std::fs::write(
            data.join("rules/models/z-custom.md"),
            "---\nid: z-custom\nlabel: Custom Reminder\nmodel: claude-opus-5-5\nrole: lead\n---\n\nStay crisp in {language}.\n",
        )
        .unwrap();
        std::fs::write(data.join("harness.json"), r#"{"disabledTools":["worktree","load_tool"],"order":{"model":["z-custom"]}}"#).unwrap();

        let config = json!({ "agent": { "profile": { "language": "ko" } } });
        let preview = preview_harness_prompt(
            &LiveFiles,
            &plugin,
            &data,
            &HarnessPreviewOptions {
                role: "lead",
                provider: "anthropic",
                model: "claude-opus-5-5",
                project_id: Some("demo"),
                config: Some(&config),
                system_locale: Some("ko-KR"),
                tools: None,
            },
        )
        .unwrap();

        let base = preview["blocks"]["base"].as_str().unwrap();
        assert!(!base.contains("Separate-branch work goes into a managed worktree"), "disabled tool block omitted");
        let core = preview["blocks"]["core"].as_str().unwrap();
        let pos_common = core.find("Common project instruction.").expect("common project injected");
        let pos_demo = core.find("Demo project instruction.").expect("demo project injected");
        assert!(pos_common < pos_demo, "common precedes project: {core}");

        let tails = preview["tailReminders"].as_array().unwrap();
        assert_eq!(tails.len(), 1, "{tails:?}");
        assert_eq!(tails[0]["id"], "z-custom");
        assert!(tails[0]["text"].as_str().unwrap().contains("Korean") || tails[0]["text"].as_str().unwrap().contains("한국어"));
        assert!(preview["text"].as_str().unwrap().contains("# Request End"));
        assert!(!preview["blocks"]["requestEnd"].as_str().unwrap().is_empty());

        // Bot role omits project instructions.
        let bot_preview = preview_harness_prompt(
            &LiveFiles,
            &plugin,
            &data,
            &HarnessPreviewOptions {
                role: "bot",
                provider: "anthropic",
                model: "claude-opus-5-5",
                project_id: Some("demo"),
                config: Some(&config),
                system_locale: Some("ko-KR"),
                tools: None,
            },
        )
        .unwrap();
        assert!(!bot_preview["blocks"]["core"].as_str().unwrap().contains("Common project instruction."));
        assert!(!bot_preview["blocks"]["core"].as_str().unwrap().contains("Demo project instruction."));
        assert_eq!(preview["tools"], json!({ "immediate": [], "deferred": [] }));
        assert_eq!(bot_preview["tools"], json!({ "immediate": [], "deferred": [] }));
    }

    #[test]
    fn preview_harness_prompt_includes_supplied_tools_for_lead_and_explorer() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src");
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let tools = HarnessPreviewTools {
            immediate: vec![json!({ "name": "read", "description": "Read a file.", "inputSchema": { "type": "object" } })],
            deferred: vec![json!({ "name": "recall", "description": "Search memory.", "inputSchema": { "type": "object" } })],
        };
        for role in ["lead", "explorer"] {
            let preview = preview_harness_prompt(
                &LiveFiles,
                &plugin,
                &data,
                &HarnessPreviewOptions { role, provider: "anthropic", model: "claude-opus-5-5", tools: Some(&tools), ..Default::default() },
            )
            .unwrap();
            assert_eq!(preview["tools"]["immediate"], json!(tools.immediate), "{role}");
            assert_eq!(preview["tools"]["deferred"], json!(tools.deferred), "{role}");
        }
    }
}
