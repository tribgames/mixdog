use std::path::Path;
use std::path::PathBuf;
use std::sync::LazyLock;

use mixdog_agent::explorer::EXPLORER_MAX_TOOL_ROUNDS;
use mixdog_agent::tail_rules::format_tail_reminders;
use mixdog_agent::tail_rules::match_owned_tail_reminders;
use mixdog_core_config::config::harness::COMMON_PROJECT_ID;
use mixdog_core_config::config::harness::HarnessMeta;
use mixdog_core_config::config::harness::apply_block_order;
use mixdog_core_config::config::harness::harness_meta_path;
use mixdog_core_config::config::harness::is_custom_system_rule_id;
use mixdog_core_config::config::harness::parse_harness_meta;
use mixdog_core_config::config::harness::parse_project_instruction;
use mixdog_core_config::config::harness::parse_system_rule;
use mixdog_core_config::config::harness::project_instruction_path;
use mixdog_core_config::config::harness::project_instruction_slug;
use mixdog_core_config::config::harness::user_system_rule_path;
use mixdog_core_config::config::hidden_agents::hidden_agents;
use mixdog_core_domains::domains::instructions::SharedRuleCondition;
use mixdog_core_domains::domains::instructions::decode_file;
use mixdog_core_domains::domains::instructions::shared_rule_body;
use mixdog_core_domains::domains::instructions::shared_rule_condition;
use mixdog_core_prompt::prompt::blocks::SystemBlocks;
use mixdog_core_prompt::prompt::compose::PART_SEPARATOR;
use mixdog_core_prompt::prompt::source_files::LiveFiles;
use mixdog_core_prompt::prompt::source_files::PromptFiles;
use mixdog_js::{JsRegex, js_trim};
use mixdog_services::memory::project::MarkerRead;
use mixdog_services::memory::project::resolve_project_id_with;
use mixdog_store::agent_mode::session_mode_of;
use mixdog_store::schema::record::Header;
use mixdog_tools::policy::surface::SessionClass;
use serde_json::Value;
use serde_json::json;

use super::route_surface::is_agent_owner;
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
const MIXY_REL: &str = "bot-mode/MIXY.md";
const AGENT_REL: &str = "agent/AGENT.md";
const EXPLORER_REL: &str = "agent/EXPLORER.md";
const LEAD_PERSONA_REL: &str = "lead/PERSONA.md";
const EXPLORER_PERSONA_REL: &str = "agent/EXPLORER_PERSONA.md";
pub const MAINTAINER_REL: &str = "agent/MAINTAINER.md";
pub const MAINTAINER_PERSONA_REL: &str = "agent/MAINTAINER_PERSONA.md";
pub const WEB_SEARCH_REL: &str = "agent/WEB_SEARCH.md";
pub const WEB_SEARCH_PERSONA_REL: &str = "agent/WEB_SEARCH_PERSONA.md";

/// Reads `data_dir/harness.json` through `files`, returning defaults when absent or invalid.
pub fn read_harness_meta_files(files: &dyn PromptFiles, data_dir: &Path) -> HarnessMeta {
    files.read(&harness_meta_path(data_dir)).map(|bytes| parse_harness_meta(&bytes)).unwrap_or_default()
}

/// Captures both user override and shipped rule paths in `files` so snapshot assembly has no gap.
fn prewarm_overlay(files: &dyn PromptFiles, plugin_root: &Path, data_dir: &Path, rel: &Path) {
    files.read(&data_dir.join("rules").join(rel));
    files.read(&plugin_root.join("rules").join(rel));
}

/// The user's `data_dir/rules/<rel>`, trimmed, when present, valid and not empty.
fn read_user_rule(files: &dyn PromptFiles, data_dir: &Path, rel: &Path) -> Option<String> {
    let text = decode_file(&files.read(&data_dir.join("rules").join(rel))?).ok()?;
    let trimmed = js_trim(&text.replace("\r\n", "\n")).to_owned();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// Reads `data_dir/rules/<rel>` when present and valid, falling back to `plugin_root/rules/<rel>`.
fn read_overlay_optional(files: &dyn PromptFiles, plugin_root: &Path, data_dir: Option<&Path>, rel: &Path) -> String {
    if let Some(text) = data_dir.and_then(|dir| read_user_rule(files, dir, rel)) {
        return text;
    }
    read_optional(files, &plugin_root.join("rules").join(rel))
}

/// The persona section of a built-in agent's persona file (the user's, over a shipped one); empty without one.
fn builtin_persona(files: &dyn PromptFiles, plugin_root: &Path, data_dir: Option<&Path>, rel: &str) -> String {
    mixdog_core_prompt::prompt::real_sources::persona_block(&read_overlay_optional(files, plugin_root, data_dir, Path::new(rel)))
}

/// A built-in agent whose prompt is fixed in code: the user's text for it (empty keeps the code's) and the
/// persona section of the user's persona file.
pub fn builtin_agent_user_text(files: &dyn PromptFiles, data_dir: &Path, agent_rel: &str, persona_rel: &str) -> (String, String) {
    let body = read_user_rule(files, data_dir, Path::new(agent_rel)).unwrap_or_default();
    let persona = read_user_rule(files, data_dir, Path::new(persona_rel)).unwrap_or_default();
    (body, mixdog_core_prompt::prompt::real_sources::persona_block(&persona))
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
    for id in custom_system_rule_ids(files, data_dir) {
        files.read(&user_system_rule_path(data_dir, &id));
    }
}

/// Reads, through `files`, `harness.json` and the shipped/user role files a session asks for.
pub fn read_role_rule_files(files: &dyn PromptFiles, plugin_root: &Path, data_dir: &Path, owner_is_agent: bool, mixy_bot: bool) {
    files.read(&harness_meta_path(data_dir));
    if owner_is_agent {
        prewarm_overlay(files, plugin_root, data_dir, Path::new(AGENT_REL));
    } else {
        for rel in [LEAD_REL, LEAD_IDENTITY_REL, LEAD_PERSONA_REL] {
            prewarm_overlay(files, plugin_root, data_dir, Path::new(rel));
        }
    }
    if mixy_bot {
        prewarm_overlay(files, plugin_root, data_dir, Path::new(MIXY_REL));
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
/// The shipped file [`build_agent_role_content`] reads.
pub fn agent_role_file(plugin_root: &Path) -> PathBuf {
    plugin_root.join("rules").join(AGENT_REL)
}

/// Resolves `rules/agent/EXPLORER.md` with user override over the shipped file, followed by Explore's persona.
pub fn build_explorer_prompt_template(files: &dyn PromptFiles, plugin_root: &Path, data_dir: Option<&Path>) -> String {
    let template = read_overlay_optional(files, plugin_root, data_dir, Path::new(EXPLORER_REL));
    let persona = builtin_persona(files, plugin_root, data_dir, EXPLORER_PERSONA_REL);
    if template.is_empty() || persona.is_empty() { template } else { format!("{template}\n\n{persona}") }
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

/// Which tool names the session may call; `lead` stands for the user-facing agent.
struct ToolPermit {
    deny: std::collections::HashSet<String>,
    allow: Option<std::collections::HashSet<String>>,
    owner_is_agent: bool,
}

impl ToolPermit {
    fn new(omit_tools: &[String], allow_tools: Option<&[String]>, owner_is_agent: bool) -> Self {
        Self { deny: key_set(omit_tools), allow: allow_tools.map(key_set), owner_is_agent }
    }

    fn tool(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        if name == "lead" {
            return !self.owner_is_agent;
        }
        !self.deny.contains(&name) && self.allow.as_ref().is_none_or(|a| a.contains(&name))
    }

    /// A shared rule's frontmatter holds: one of its `tools` is callable, and `for: bots` only in bot mode.
    fn condition(&self, condition: &SharedRuleCondition, bot_mode: bool) -> bool {
        let tools = condition.tools.is_empty() || condition.tools.iter().any(|t| self.tool(t));
        let roles = condition.roles.is_empty() || condition.roles.iter().any(|role| role == "bots" && bot_mode);
        tools && roles
    }
}

/// `omitToolRoutes`: drops the marked blocks none of whose tools the session may call.
pub fn omit_tool_routes(text: &str, omit_tools: &[String], allow_tools: Option<&[String]>, owner_is_agent: bool) -> String {
    let permit = ToolPermit::new(omit_tools, allow_tools, owner_is_agent);
    let permitted = |name: &str| permit.tool(name);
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

struct SharedRuleEntry {
    body: String,
    condition: SharedRuleCondition,
    /// A user-created rule: literal text, in every session.
    custom: bool,
}

/// The ids of the user's custom system rules (`data_dir/rules/shared/user-*.md`), sorted.
fn custom_system_rule_ids(files: &dyn PromptFiles, data_dir: &Path) -> Vec<String> {
    let mut ids: Vec<String> = file_names(files, &data_dir.join("rules").join("shared"))
        .unwrap_or_default()
        .into_iter()
        .filter_map(|name| name.strip_suffix(".md").filter(|stem| is_custom_system_rule_id(stem)).map(str::to_owned))
        .collect();
    ids.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    ids
}

/// The enabled shared rules in order, the user's custom rules among them; the condition is the shipped file's, so an
/// override edits only the text.
fn shared_rule_entries(files: &dyn PromptFiles, plugin_root: &Path, data_dir: Option<&Path>, meta: &HarnessMeta) -> Vec<SharedRuleEntry> {
    let dir = plugin_root.join("rules").join("shared");
    let shipped = markdown_names(files, &dir).unwrap_or_default().into_iter().filter_map(|name| Some((name.strip_suffix(".md")?.to_owned(), false)));
    let custom = data_dir.map(|data| custom_system_rule_ids(files, data)).unwrap_or_default().into_iter().map(|id| (id, true));
    let enabled: Vec<(String, bool)> = shipped.chain(custom).filter(|(stem, _)| !meta.is_block_disabled("shared", stem)).collect();
    let ordered = apply_block_order(enabled, meta.order.get("shared").map(Vec::as_slice), |(stem, _)| stem.as_str());
    ordered
        .into_iter()
        .filter_map(|(stem, custom)| {
            let rel = Path::new("shared").join(format!("{stem}.md"));
            if custom {
                let text = data_dir.and_then(|data| decode_file(&files.read(&data.join("rules").join(&rel))?).ok())?;
                let body = parse_system_rule(&text, &stem).body;
                if body.is_empty() {
                    return None;
                }
                return Some(SharedRuleEntry { body, condition: SharedRuleCondition::default(), custom: true });
            }
            let body = data_dir
                .and_then(|data| read_user_rule(files, data, &rel))
                .unwrap_or_else(|| shared_rule_body(&read_optional(files, &plugin_root.join("rules").join(&rel))));
            if body.is_empty() {
                return None;
            }
            let condition = shared_rule_condition(&read_optional(files, &plugin_root.join("rules").join(&rel)));
            Some(SharedRuleEntry { body, condition, custom: false })
        })
        .collect()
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

/// `buildSharedToolContent`: reads shared rules with user overlay, honoring `HarnessMeta` disable and order. `omit_tools`
/// carries the tools the session is denied, its class's `harness.json` list included (`GateSnapshot::harness`).
pub fn build_shared_tool_content(
    files: &dyn PromptFiles,
    plugin_root: &Path,
    data_dir: Option<&Path>,
    omit_tools: &[String],
    allow_tools: Option<&[String]>,
    owner_is_agent: bool,
    bot_mode: bool,
) -> String {
    let meta = data_dir.map(|dir| read_harness_meta_files(files, dir)).unwrap_or_default();
    let permit = ToolPermit::new(omit_tools, allow_tools, owner_is_agent);
    // Each run of shipped rules goes through the tool markers as one text, as without custom rules; a custom rule is literal.
    let mut parts = Vec::new();
    let mut shipped_run: Vec<String> = Vec::new();
    let flush = |run: &mut Vec<String>, parts: &mut Vec<String>| {
        if !run.is_empty() {
            let text = omit_tool_routes(&std::mem::take(run).join("\n\n"), omit_tools, allow_tools, owner_is_agent);
            if !text.is_empty() {
                parts.push(text);
            }
        }
    };
    for entry in shared_rule_entries(files, plugin_root, data_dir, &meta).into_iter().filter(|entry| permit.condition(&entry.condition, bot_mode)) {
        if entry.custom {
            flush(&mut shipped_run, &mut parts);
            parts.push(entry.body);
        } else {
            shipped_run.push(entry.body);
        }
    }
    flush(&mut shipped_run, &mut parts);
    parts.join("\n\n")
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
    omit_tool_routes(&parts.join("\n"), omit_tools, allow_tools, false)
}

/// `_buildBaseRules` (BP1): the shared tool policy, then this route's rules.
#[allow(clippy::too_many_arguments, reason = "each input selects which rules apply")]
pub fn build_base_rules(
    files: &dyn PromptFiles,
    plugin_root: &Path,
    data_dir: Option<&Path>,
    provider: &str,
    model: &str,
    omit_tools: &[String],
    allow_tools: Option<&[String]>,
    owner_is_agent: bool,
    bot_mode: bool,
) -> String {
    [
        build_shared_tool_content(files, plugin_root, data_dir, omit_tools, allow_tools, owner_is_agent, bot_mode),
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
}

/// `buildLeadRoleContent`: reads the split Lead files with user overlay and `HarnessMeta` disable; `class` (a Lead's or a
/// bot's) picks the `harness.json` tool list whose routes it leaves out.
pub fn build_lead_role_content(
    files: &dyn PromptFiles,
    plugin_root: &Path,
    data_dir: Option<&Path>,
    include_lead_brief: bool,
    part: LeadPart,
    class: SessionClass,
) -> String {
    let (role_id, rel) = match part {
        LeadPart::Common => ("lead", LEAD_REL),
        LeadPart::Identity => ("lead-identity", LEAD_IDENTITY_REL),
    };
    let meta = data_dir.map(|dir| read_harness_meta_files(files, dir)).unwrap_or_default();
    let raw = if meta.is_block_disabled("role", role_id) { String::new() } else { read_overlay_optional(files, plugin_root, data_dir, Path::new(rel)) };
    if part == LeadPart::Identity {
        let persona =
            if meta.is_block_disabled("role", "lead-persona") { String::new() } else { builtin_persona(files, plugin_root, data_dir, LEAD_PERSONA_REL) };
        return [raw, persona].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n\n");
    }
    if raw.is_empty() {
        return String::new();
    }
    let mut omit: Vec<String> = if include_lead_brief { Vec::new() } else { vec!["agent".to_owned()] };
    extend_with_harness_disabled(&mut omit, meta.disabled_tools_for(class));
    omit_tool_routes(&raw, &omit, None, false)
}

/// Mixy's role file (`# Your Role`) with user overlay, its tool-marked blocks kept only for callable tools.
pub fn build_mixy_role_content(
    files: &dyn PromptFiles,
    plugin_root: &Path,
    data_dir: Option<&Path>,
    omit_tools: &[String],
    allow_tools: Option<&[String]>,
    owner_is_agent: bool,
) -> String {
    let meta = data_dir.map(|dir| read_harness_meta_files(files, dir)).unwrap_or_default();
    if meta.is_block_disabled("role", "mixy") {
        return String::new();
    }
    let raw = read_overlay_optional(files, plugin_root, data_dir, Path::new(MIXY_REL));
    let body = omit_tool_routes(&raw, omit_tools, allow_tools, owner_is_agent);
    if body.is_empty() { String::new() } else { format!("# Your Role\n\n{body}") }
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

/// What `instructions/previewHarness` is read from: the header a new session of the role is seeded with, never stored
/// (`None` for the explorer, whose prompt is its template), and the tool definitions its first request sends.
#[derive(Clone, Debug, Default)]
pub struct HarnessPreviewSession {
    pub header: Option<Header>,
    pub tools: HarnessPreviewTools,
}

/// Whether `role` is a valid target for `instructions/previewHarness`.
pub fn is_valid_preview_role(role: &str) -> bool {
    matches!(role, "lead" | "bot" | "mixy" | "agent" | "explorer")
}

/// The project a preview names, as its instruction slug; `None` when it names none.
pub fn preview_project_slug(project_id: Option<&str>) -> Result<Option<String>, String> {
    project_id
        .map(js_trim)
        .filter(|id| !id.is_empty())
        .map(|raw| project_instruction_slug(raw).ok_or_else(|| format!("invalid project id \"{raw}\"")))
        .transpose()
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
    /// [`HarnessPreviewSession::header`].
    pub session: Option<&'a Header>,
    pub tools: Option<&'a HarnessPreviewTools>,
}

/// The explorer's preview: its one system prompt, the shipped template rendered or the built-in one.
fn preview_explorer_prompt(
    files: &dyn PromptFiles,
    plugin_root: &Path,
    data_dir: &Path,
    options: &HarnessPreviewOptions<'_>,
    project_slug: Option<String>,
) -> Value {
    let template = build_explorer_prompt_template(files, plugin_root, Some(data_dir));
    let text = if template.is_empty() {
        mixdog_agent::explorer::system_prompt()
    } else {
        mixdog_agent::explorer::render_system_prompt(&template, EXPLORER_MAX_TOOL_ROUNDS)
    };
    let mut sections = Vec::new();
    push_section(&mut sections, "role/explorer".into(), "role", "Explorer".into(), "core", &text);
    json!({
        "role": options.role,
        "provider": options.provider,
        "model": options.model,
        "projectId": project_slug,
        "text": text,
        "totalChars": text.chars().count(),
        "blocks": { "base": "", "stable": "", "core": text, "environment": "", "requestEnd": "" },
        "sections": sections,
        "tailReminders": [],
        "tools": preview_tools_json(options.tools),
    })
}

/// `block` cut at its top-level `# ` headings outside code fences, each part labelled by its heading (`untitled` for
/// text before the first) and without the separator that ends it.
fn heading_sections<'a>(block: &'a str, untitled: &'a str) -> Vec<(&'a str, &'a str)> {
    let mut starts = vec![0];
    let mut fenced = false;
    let mut offset = 0;
    for line in block.split_inclusive('\n') {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        } else if !fenced && offset > 0 && line.starts_with("# ") {
            starts.push(offset);
        }
        offset += line.len();
    }
    starts.push(block.len());
    starts
        .windows(2)
        .filter_map(|pair| {
            let part = block[pair[0]..pair[1]].trim_end().trim_end_matches("---").trim_end();
            let label = part.lines().next().and_then(|line| line.strip_prefix("# ")).map_or(untitled, str::trim);
            (!part.trim().is_empty()).then_some((label, part))
        })
        .collect()
}

/// Builds the `instructions/previewHarness` payload (`text`, `totalChars`, `blocks`, `sections`, `tailReminders`, `tools`)
/// from the session a new thread of the role is seeded with: its system messages as the request sends them, cut at
/// their headings for the sections, and the request-end reminders its sends carry.
pub fn preview_harness_prompt(files: &dyn PromptFiles, plugin_root: &Path, data_dir: &Path, options: &HarnessPreviewOptions<'_>) -> Result<Value, String> {
    let (role, provider, model) = (options.role, options.provider, options.model);
    if !is_valid_preview_role(role) {
        return Err("role must be one of lead, bot, mixy, agent, explorer".into());
    }
    let project_slug = preview_project_slug(options.project_id)?;
    if role == "explorer" {
        return Ok(preview_explorer_prompt(files, plugin_root, data_dir, options, project_slug));
    }
    let header = options.session.ok_or_else(|| format!("no {role} session was seeded for the preview"))?;
    let blocks = SystemBlocks::from_header(header);
    let (base, stable, core, environment) =
        (blocks.base.unwrap_or_default(), blocks.stable.unwrap_or_default(), blocks.core.unwrap_or_default(), blocks.env.unwrap_or_default());
    let mut sections = Vec::new();
    for (group, tier, untitled, block) in [
        ("base", "base", "Base Rules", &base),
        ("stable", "stable", "Stable Context", &stable),
        ("core", "core", "Core", &core),
        ("environment", "core", "Environment", &environment),
    ] {
        for (index, (label, content)) in heading_sections(block, untitled).into_iter().enumerate() {
            push_section(&mut sections, format!("{group}/{index}"), group, label.to_owned(), tier, content);
        }
    }
    // The reminder the session's sends carry (`tail_reminder`): its role and language as the seeded header records them.
    let tail_ctx = super::tail::tail_context(header, || None);
    let tail_rules = super::tail::load_tail_rules_files(files, &plugin_root.join("rules"), data_dir);
    let matched_tail = match_owned_tail_reminders(&tail_ctx, model, &tail_rules);
    for item in &matched_tail {
        push_section(&mut sections, format!("model/{}", item.id), "model", item.label.clone(), "request-end", &item.text);
    }
    let tail_reminders: Vec<Value> = matched_tail.iter().map(|item| json!({ "id": item.id, "label": item.label, "text": item.text })).collect();
    let request_end = format_tail_reminders(&matched_tail).unwrap_or_default();
    let request_end_preview = if request_end.is_empty() { String::new() } else { format!("# Request End\n\n{request_end}") };

    let text = [base.as_str(), stable.as_str(), core.as_str(), environment.as_str(), request_end_preview.as_str()]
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
        "blocks": { "base": base, "stable": stable, "core": core, "environment": environment, "requestEnd": request_end },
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
    let bot_mode = !owner_is_agent && session.as_object().is_some_and(|header| session_mode_of(header) == "agent");
    let previous =
        build_base_rules(&LiveFiles, plugin_root, None, &previous_provider, previous_model, &omit(previous_model), allow.as_deref(), owner_is_agent, bot_mode);
    let next = build_base_rules(&LiveFiles, plugin_root, None, &provider, &model, &omit(&model), allow.as_deref(), owner_is_agent, bot_mode);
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

    /// Mixy's rule edited under `agent-mode/`, its backup and a legacy profile body all survive the upgrade whichever
    /// of the agent-store (body) and shared-rule (folder) migrations runs first.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_agent_mode_mixy_edit_survives_both_migrations_in_either_order() {
        use mixdog_core_agents::agents::store_migration::MixyBodyReport;
        use mixdog_core_agents::agents::store_migration::migrate_mixy_agent_body;
        use mixdog_core_domains::domains::instructions::migrate_shared_rules;
        let write = |path: &Path, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        for body_first in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let (data, shipped) = (root.path().join("data"), root.path().join("shipped"));
            write(&shipped.join("rules/bot-mode/MIXY.md"), "- Shipped rule.\n");
            write(&data.join("rules/agent-mode/MIXY.md"), "- Custom rule.\n");
            write(&data.join("rules/agent-mode/MIXY.md.bak"), "- Older custom rule.\n");
            write(&data.join("bots/migration.json"), "{\"version\":1,\"bots\":[]}\n");
            write(&data.join("bots/mixy/AGENT.md"), "- Extra profile note.\n");
            let tokens = mixdog_rt::testing::tokens();
            let cancel = mixdog_rt::CancellationToken::new();
            let body = || {
                let (d, s) = (data.clone(), shipped.clone());
                mixdog_core_base::support::on_lane(tokens.durability_io, &cancel, move |lane| migrate_mixy_agent_body(lane, &d, &s))
            };
            let report = if body_first {
                let report = body().await.unwrap();
                migrate_shared_rules(data.clone(), &tokens).await.unwrap();
                report
            } else {
                migrate_shared_rules(data.clone(), &tokens).await.unwrap();
                body().await.unwrap()
            };
            assert_eq!(report, MixyBodyReport { migrated: true, failed: false }, "body first: {body_first}");
            assert_eq!(
                std::fs::read_to_string(data.join("rules/bot-mode/MIXY.md")).unwrap(),
                "- Custom rule.\n\n- Extra profile note.\n",
                "body first: {body_first}"
            );
            assert!(data.join("rules/bot-mode/MIXY.md.bak").is_file(), "body first: {body_first}");
            assert!(!data.join("rules/agent-mode/MIXY.md").exists() && !data.join("rules/agent-mode/MIXY.md.bak").exists());
            assert!(!data.join("bots/mixy/AGENT.md").exists());
        }
    }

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
            build_shared_tool_content(&LiveFiles, &plugin_root, None, &omit, allow.as_deref(), false, false)
        };
        assert!(shared(&[], None).contains(rule), "a session whose catalog holds worktree reads the rule");
        assert!(shared(&[], Some(&["read", "shell", "worktree"])).contains(rule));
        assert!(!shared(&["worktree"], None).contains(rule), "Git feature off: the tool is denied, the rule goes");
        assert!(!shared(&[], Some(&["read", "shell"])).contains(rule), "an allowlist without worktree drops the rule");
        for entry in shared_rule_entries(&LiveFiles, &plugin_root, None, &HarnessMeta::default()) {
            let title = entry.body.lines().next().unwrap_or_default().to_owned();
            assert!(!entry.condition.tools.iter().any(|tool| tool.eq_ignore_ascii_case("git")), "{title} is marked for git");
            assert!(split_lines(&entry.body).iter().all(|line| marker_tools(line).is_none()), "{title} keeps an inline marker");
        }
    }

    /// A shared rule's frontmatter decides the whole file: `tools` keeps it while one named tool is callable, `for: bots`
    /// only in bot mode. The condition is the shipped file's; an override's own frontmatter is text.
    #[test]
    fn shared_rule_frontmatter_decides_the_whole_file() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = dir.path().join("plugin");
        let data = dir.path().join("data");
        std::fs::create_dir_all(plugin.join("rules/shared")).unwrap();
        std::fs::create_dir_all(data.join("rules/shared")).unwrap();
        std::fs::write(plugin.join("rules/shared/01-plain.md"), "# Plain\n\n- Always here.\n").unwrap();
        std::fs::write(plugin.join("rules/shared/02-memory.md"), "---\ntools: Recall, memory\n---\n\n# Memory\n\n- Memory rule.\n").unwrap();
        std::fs::write(plugin.join("rules/shared/03-bots.md"), "---\nfor: bots\n---\n\n# Bots\n\n- Bot rule.\n").unwrap();
        std::fs::write(data.join("rules/shared/02-memory.md"), "# Memory\n\n- Edited memory rule.\n").unwrap();
        let shared = |omit: &[&str], allow: Option<&[&str]>, owner_is_agent: bool, bot_mode: bool| {
            let omit: Vec<String> = omit.iter().map(|name| (*name).to_owned()).collect();
            let allow: Option<Vec<String>> = allow.map(|names| names.iter().map(|name| (*name).to_owned()).collect());
            build_shared_tool_content(&LiveFiles, &plugin, Some(&data), &omit, allow.as_deref(), owner_is_agent, bot_mode)
        };

        assert_eq!(shared(&[], None, false, false), "# Plain\n\n- Always here.\n\n# Memory\n\n- Edited memory rule.");
        assert!(shared(&["memory"], None, false, false).contains("Edited memory rule."), "recall alone keeps it");
        assert!(!shared(&["recall", "memory"], None, false, false).contains("# Memory"));
        assert!(!shared(&[], Some(&["read"]), false, false).contains("# Memory"));
        assert!(shared(&[], None, true, false).contains("Edited memory rule."));
        assert!(shared(&[], None, false, true).ends_with("# Bots\n\n- Bot rule."), "bot mode adds the bots rule");

        // A user shared-rule override starting with `---` stays literal text instead of being stripped as frontmatter.
        std::fs::write(data.join("rules/shared/01-plain.md"), "---\nfoo\n---").unwrap();
        assert!(shared(&[], None, false, false).starts_with("---\nfoo\n---"));
    }

    /// The bundled Lead common rules carry the one progress rule every user-facing session shares; delegation and bot
    /// conduct are shared rules gated by the `agent` tool and bot mode.
    #[test]
    fn bundled_rules_split_lead_agents_and_bot_mode() {
        let plugin_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src");
        let identity = build_lead_role_content(&LiveFiles, &plugin_root, None, true, LeadPart::Identity, SessionClass::Lead);
        assert_eq!(identity, "You are Mixdog, a coding agent.");
        let common = build_lead_role_content(&LiveFiles, &plugin_root, None, true, LeadPart::Common, SessionClass::Lead);
        assert!(common.contains("Before your first tool call on a user request"), "{common}");
        assert!(!common.contains("You are Mixdog, a coding agent."));
        assert!(!common.contains("Brief in English"), "delegation moved to the agents rule");

        let shared = |omit: &[&str], bot_mode: bool| {
            let omit: Vec<String> = omit.iter().map(|name| (*name).to_owned()).collect();
            build_shared_tool_content(&LiveFiles, &plugin_root, None, &omit, None, false, bot_mode)
        };
        assert!(shared(&[], false).contains("Brief in English"));
        assert!(!shared(&["agent"], false).contains("Brief in English"), "no agent tool, no delegation rules");
        assert!(!shared(&[], false).contains("HEARTBEAT_QUIET"), "a coding Lead never reads bot conduct");
        assert!(shared(&[], true).contains("HEARTBEAT_QUIET"));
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

        let shared = build_shared_tool_content(&LiveFiles, &plugin, Some(&data), &[], None, false, false);
        let pos_second = shared.find("User second.").expect("user override applied");
        let pos_first = shared.find("Shipped first.").expect("invalid override fell back to shipped");
        assert!(pos_second < pos_first, "order honored: {shared}");
        assert!(!shared.contains("Third"), "disabled block omitted: {shared}");
        assert!(build_lead_role_content(&LiveFiles, &plugin, Some(&data), true, LeadPart::Common, SessionClass::Lead).is_empty());
    }

    /// A user's own system rule joins the shared rules at its place in the order, literal (a tool marker in it stays text)
    /// and in every session; switched off it leaves, and without one the text is byte for byte what it was.
    #[test]
    fn custom_system_rules_join_in_order_as_literal_text() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = dir.path().join("plugin");
        let data = dir.path().join("data");
        std::fs::create_dir_all(plugin.join("rules/shared")).unwrap();
        std::fs::create_dir_all(data.join("rules/shared")).unwrap();
        std::fs::write(plugin.join("rules/shared/01-first.md"), "# First\n<!-- tools: shell -->\n- Shell line.\n").unwrap();
        std::fs::write(plugin.join("rules/shared/02-second.md"), "---\nfor: bots\n---\n\n# Second\nBots only.\n").unwrap();
        let shared = |omit: &[&str]| {
            let omit: Vec<String> = omit.iter().map(|name| (*name).to_owned()).collect();
            build_shared_tool_content(&LiveFiles, &plugin, Some(&data), &omit, None, false, false)
        };
        let before = shared(&["shell"]);
        assert_eq!(before, "# First");

        std::fs::write(data.join("rules/shared/user-mine.md"), "---\nlabel: Mine\n---\n\n# Mine\n<!-- tools: shell -->\n- Kept.\n").unwrap();
        std::fs::write(data.join("rules/shared/user-mine-2.md"), "---\nlabel: Mine 2\n---\n\nSecond custom.\n").unwrap();
        std::fs::write(data.join("harness.json"), r#"{"order":{"shared":["user-mine-2","01-first","02-second","user-mine"]}}"#).unwrap();
        assert_eq!(shared(&["shell"]), "Second custom.\n\n# First\n\n# Mine\n<!-- tools: shell -->\n- Kept.");
        std::fs::write(data.join("harness.json"), r#"{"disabledBlocks":["shared/user-mine-2"]}"#).unwrap();
        assert_eq!(shared(&["shell"]), "# First\n\n# Mine\n<!-- tools: shell -->\n- Kept.", "unlisted custom rules follow the shipped ones");

        std::fs::remove_file(data.join("rules/shared/user-mine.md")).unwrap();
        std::fs::remove_file(data.join("rules/shared/user-mine-2.md")).unwrap();
        std::fs::remove_file(data.join("harness.json")).unwrap();
        assert_eq!(shared(&["shell"]), before);
    }

    /// Built-in agents keep their own AGENT.md and PERSONA.md: the Lead's persona follows its identity, Explore's
    /// follows its template, and a fixed-prompt agent reads only the user's files.
    #[test]
    fn builtin_agents_read_their_own_persona_and_instructions() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = dir.path().join("plugin");
        let data = dir.path().join("data");
        std::fs::create_dir_all(plugin.join("rules/lead")).unwrap();
        std::fs::create_dir_all(plugin.join("rules/agent")).unwrap();
        std::fs::create_dir_all(data.join("rules/lead")).unwrap();
        std::fs::create_dir_all(data.join("rules/agent")).unwrap();
        std::fs::write(plugin.join("rules/lead/identity.md"), "You are Mixdog.\n").unwrap();
        std::fs::write(plugin.join("rules/agent/EXPLORER.md"), "Explore read-only.\n").unwrap();
        assert_eq!(build_lead_role_content(&LiveFiles, &plugin, Some(&data), true, LeadPart::Identity, SessionClass::Lead), "You are Mixdog.");
        assert_eq!(build_explorer_prompt_template(&LiveFiles, &plugin, Some(&data)), "Explore read-only.");
        assert_eq!(builtin_agent_user_text(&LiveFiles, &data, MAINTAINER_REL, MAINTAINER_PERSONA_REL), (String::new(), String::new()));

        std::fs::write(data.join("rules/lead/PERSONA.md"), "Warm and brief.\n").unwrap();
        std::fs::write(data.join("rules/agent/EXPLORER_PERSONA.md"), "Terse.\n").unwrap();
        std::fs::write(data.join("rules/agent/MAINTAINER.md"), "Flag billing errors.\n").unwrap();
        let identity = build_lead_role_content(&LiveFiles, &plugin, Some(&data), true, LeadPart::Identity, SessionClass::Lead);
        assert!(identity.starts_with("You are Mixdog.\n\n## Persona\n"), "{identity}");
        assert!(identity.ends_with("Warm and brief."), "{identity}");
        let explorer = build_explorer_prompt_template(&LiveFiles, &plugin, Some(&data));
        assert!(explorer.starts_with("Explore read-only.\n\n## Persona\n") && explorer.ends_with("Terse."), "{explorer}");
        assert_eq!(builtin_agent_user_text(&LiveFiles, &data, MAINTAINER_REL, MAINTAINER_PERSONA_REL), ("Flag billing errors.".to_owned(), String::new()));

        std::fs::write(data.join("harness.json"), r#"{"disabledBlocks":["role/lead-persona"]}"#).unwrap();
        assert_eq!(build_lead_role_content(&LiveFiles, &plugin, Some(&data), true, LeadPart::Identity, SessionClass::Lead), "You are Mixdog.");
    }

    /// A seeded Lead session's header: its four system messages and the language it records.
    fn seeded_lead_header() -> Header {
        let mut header = json!({ "provider": "anthropic", "model": "claude-opus-5-5", "sessionMode": "coding", "bp3EnvSplit": true,
            "responseLanguage": { "id": "ko", "name": "Korean" } })
        .as_object()
        .unwrap()
        .clone();
        SystemBlocks {
            base: Some("# Tool Calls\n\nCall tools.\n\n```md\n# not a heading\n```\n\n# Plan\n\nKeep a list.".into()),
            stable: Some("# Output Style\n\nBrief.".into()),
            core: Some(format!("# Active Workflow: Default\n\nAct.{PART_SEPARATOR}# Orchestration Mode\n\nBalanced.")),
            env: Some(format!("# Session\nCwd: /w\nModel: Opus{PART_SEPARATOR}# Language\n\n- Write in Korean.")),
            combined: false,
        }
        .write(&mut header);
        header
    }

    #[test]
    fn preview_harness_prompt_sends_the_seeded_blocks_and_the_sessions_tail_reminders() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src");
        let data = dir.path().join("data");
        std::fs::create_dir_all(data.join("rules/models")).unwrap();
        std::fs::write(
            data.join("rules/models/z-custom.md"),
            "---\nid: z-custom\nlabel: Custom Reminder\nmodel: claude-opus-5-5\nrole: lead\n---\n\nStay crisp in {language}.\n",
        )
        .unwrap();
        std::fs::write(data.join("harness.json"), r#"{"order":{"model":["z-custom"]}}"#).unwrap();
        let header = seeded_lead_header();
        let options = HarnessPreviewOptions { role: "lead", provider: "anthropic", model: "claude-opus-5-5", session: Some(&header), ..Default::default() };
        let preview = preview_harness_prompt(&LiveFiles, &plugin, &data, &options).unwrap();

        let blocks = SystemBlocks::from_header(&header);
        let request_end = preview["blocks"]["requestEnd"].as_str().unwrap();
        assert!(!request_end.is_empty());
        let sent = [blocks.base.unwrap(), blocks.stable.unwrap(), blocks.core.unwrap(), blocks.env.unwrap(), format!("# Request End\n\n{request_end}")];
        assert_eq!(preview["text"], json!(sent.join(PART_SEPARATOR)), "the seeded system messages, in request order, then the request end");

        let sections = preview["sections"].as_array().unwrap();
        let labelled: Vec<(&str, &str)> = sections
            .iter()
            .filter(|section| section["group"] != "model")
            .map(|section| (section["label"].as_str().unwrap(), section["tier"].as_str().unwrap()))
            .collect();
        assert_eq!(
            labelled,
            [
                ("Tool Calls", "base"),
                ("Plan", "base"),
                ("Output Style", "stable"),
                ("Active Workflow: Default", "core"),
                ("Orchestration Mode", "core"),
                ("Session", "core"),
                ("Language", "core")
            ]
        );
        assert!(!sections.iter().any(|section| section["content"].as_str().unwrap().ends_with("---")), "no part keeps its separator");

        let tails = preview["tailReminders"].as_array().unwrap();
        let ids: Vec<&str> = tails.iter().map(|tail| tail["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["z-custom", "opus-5-5-language"], "the ordered custom rule, then the shipped one: {tails:?}");
        assert!(tails[0]["text"].as_str().unwrap().contains("Korean"));
    }

    #[test]
    fn preview_harness_prompt_includes_supplied_tools_and_needs_a_seeded_session() {
        let dir = tempfile::tempdir().unwrap();
        let plugin = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src");
        let data = dir.path().join("data");
        std::fs::create_dir_all(&data).unwrap();
        let tools = HarnessPreviewTools {
            immediate: vec![json!({ "name": "read", "description": "Read a file.", "inputSchema": { "type": "object" } })],
            deferred: vec![json!({ "name": "recall", "description": "Search memory.", "inputSchema": { "type": "object" } })],
        };
        let header = seeded_lead_header();
        for (role, session) in [("lead", Some(&header)), ("explorer", None)] {
            let options = HarnessPreviewOptions { role, provider: "anthropic", model: "claude-opus-5-5", session, tools: Some(&tools), ..Default::default() };
            let preview = preview_harness_prompt(&LiveFiles, &plugin, &data, &options).unwrap();
            assert_eq!(preview["tools"]["immediate"], json!(tools.immediate), "{role}");
            assert_eq!(preview["tools"]["deferred"], json!(tools.deferred), "{role}");
        }
        let unseeded = HarnessPreviewOptions { role: "lead", provider: "anthropic", model: "claude-opus-5-5", ..Default::default() };
        assert!(preview_harness_prompt(&LiveFiles, &plugin, &data, &unseeded).is_err());
        let bad_project = HarnessPreviewOptions { project_id: Some("../x"), session: Some(&header), ..unseeded };
        assert!(preview_harness_prompt(&LiveFiles, &plugin, &data, &bad_project).is_err());
    }
}
