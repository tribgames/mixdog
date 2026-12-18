use std::path::Path;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use mixdog_core_prompt::prompt::source_files::LiveFiles;
use mixdog_core_prompt::prompt::source_files::PromptFiles;
use mixdog_js::{JsRegex, js_trim};
use serde_json::Value;

use super::tool_pool::model_surface::workflow_disallows_agent_tool;
use super::tool_surface::unused_model_edit_tool_name;
use mixdog_core_config::config::hidden_agents::hidden_agents;
use mixdog_store::agent_mode::session_mode_of;

static FRONTMATTER: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^---[ \t]*\r?\n([\s\S]*?)\r?\n---[ \t]*(?:\r?\n|$)", ""));
static FRONTMATTER_STRIP: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^---[ \t]*\r?\n[\s\S]*?\r?\n---[ \t]*(?:\r?\n|$)", ""));
static LINE_BREAK: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\r?\n", ""));
static TOOL_MARKER: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^[ \t]*<!--[ \t]*tools:[ \t]*([^>]*?)[ \t]*-->[ \t]*$", ""));
static FIRST_NON_SPACE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\S", ""));
static TRAILING_BLANKS: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"[ \t]+\n", "g"));
static BLANK_RUNS: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\n{3,}", "g"));
pub(super) static KEY_VALUE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^([A-Za-z0-9_-]+):\s*(.*?)\s*$", ""));
pub(super) static QUOTE_EDGES: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r#"^['"]|['"]$"#, "g"));
static LEAD_IDENTITY_LINE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^- (You are Mixdog, a coding agent\.)\n", "m"));
static LEAD_PROGRESS_PASSAGE: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r" (Before\s+your\s+first\s+tool\s+call,[\s\S]*?narration\s+or\s+plan\s+repeats\.)", ""));
static LEAD_PROGRESS_MISSING_WARNED: AtomicBool = AtomicBool::new(false);
static LEAD_REPORT_PASSAGE: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r" (When\s+a\s+review\s+is\s+due,[\s\S]*?never\s+report\s+it\s+as\s+done\.)", ""));

const AGENT_MODE_PROGRESS: &str = "- Answer chat directly. Quick tool use (checking memory, a lookup,\n  leaving a reaction) needs no announcement. When starting longer work\n  (research, delegation, multi-step tasks), say in one line what you are\n  doing, stay quiet between tool calls, and share the result when it\n  finishes.";
const AGENT_MODE_REPORT: &str = "- Relay agent reports faithfully. Use a fresh, uninvolved reviewer for\n  the first review; send only concrete fixes back to that reviewer,\n  never rerun passing checks without new evidence, and check feature seams\n  before reporting done.";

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

/// `readMarkdownDirectory`.
fn read_markdown_directory(files: &dyn PromptFiles, dir: &Path) -> String {
    let Some(names) = markdown_names(files, dir) else { return String::new() };
    names.iter().map(|n| read_optional(files, &dir.join(n))).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// Reads, through `files`, the rule files [`build_base_rules`] asks for.
pub fn read_base_rule_files(files: &dyn PromptFiles, plugin_root: &Path) {
    let rules = plugin_root.join("rules");
    for dir in [rules.join("shared"), rules.join("routes")] {
        for name in markdown_names(files, &dir).unwrap_or_default() {
            files.read(&dir.join(name));
        }
    }
}

/// The file [`build_lead_role_content`] reads.
pub fn lead_role_file(plugin_root: &Path) -> PathBuf {
    plugin_root.join("rules").join("lead").join("LEAD.md")
}

/// The file [`build_agent_mode_content`] reads for `part`; an unknown name reads as `conduct`.
pub fn agent_mode_file(plugin_root: &Path, part: &str) -> PathBuf {
    plugin_root.join("rules").join("agent-mode").join(if part == "mixy" { "MIXY.md" } else { "AGENT_MODE.md" })
}

/// The file [`build_agent_role_content`] reads.
pub fn agent_role_file(plugin_root: &Path) -> PathBuf {
    plugin_root.join("rules").join("agent").join("AGENT.md")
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

/// `buildSharedToolContent`.
pub fn build_shared_tool_content(
    files: &dyn PromptFiles,
    plugin_root: &Path,
    omit_tools: &[String],
    allow_tools: Option<&[String]>,
    owner_is_agent: bool,
) -> String {
    omit_tool_routes(&read_markdown_directory(files, &plugin_root.join("rules").join("shared")), omit_tools, allow_tools, owner_is_agent)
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
    provider: &str,
    model: &str,
    omit_tools: &[String],
    allow_tools: Option<&[String]>,
) -> String {
    let dir = plugin_root.join("rules").join("routes");
    let mut parts = Vec::new();
    for name in markdown_names(files, &dir).unwrap_or_default() {
        let raw = read_optional(files, &dir.join(&name));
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
pub fn build_base_rules(
    files: &dyn PromptFiles,
    plugin_root: &Path,
    provider: &str,
    model: &str,
    omit_tools: &[String],
    allow_tools: Option<&[String]>,
    owner_is_agent: bool,
) -> String {
    [
        build_shared_tool_content(files, plugin_root, omit_tools, allow_tools, owner_is_agent),
        build_route_rules_content(files, plugin_root, provider, model, omit_tools, allow_tools),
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

/// `buildLeadRoleContent`: LEAD.md split for BP3 prefix sharing.
pub fn build_lead_role_content(files: &dyn PromptFiles, plugin_root: &Path, include_lead_brief: bool, part: LeadPart) -> String {
    let raw = read_optional(files, &lead_role_file(plugin_root));
    if raw.is_empty() {
        return String::new();
    }
    let omit: Vec<String> = if include_lead_brief { Vec::new() } else { vec!["agent".to_owned()] };
    let lead = omit_tool_routes(&raw, &omit, None, false);
    if part == LeadPart::Identity {
        return LEAD_IDENTITY_LINE.captures(&lead).and_then(|c| c.get(1)).unwrap_or_default().to_owned();
    }
    let progress = LEAD_PROGRESS_PASSAGE.captures(&lead);
    if progress.is_none() && !LEAD_PROGRESS_MISSING_WARNED.swap(true, Ordering::Relaxed) {
        mixdog_rt::node_stderr!(
            "[rules] {} did not match LEAD_PROGRESS_PASSAGE; keeping Common intact and injecting AGENT_MODE_PROGRESS for bot sessions",
            lead_role_file(plugin_root).display()
        );
    }
    let report = LEAD_REPORT_PASSAGE.captures(&lead);
    if matches!(part, LeadPart::Coding | LeadPart::Agent) {
        let agent_mode = part == LeadPart::Agent;
        let bullets: Vec<String> = [
            if agent_mode { Some(AGENT_MODE_PROGRESS.to_owned()) } else { progress.as_ref().map(|p| format!("- {}", p.get(1).unwrap_or_default())) },
            report.as_ref().map(|r| if agent_mode { AGENT_MODE_REPORT.to_owned() } else { format!("- {}", r.get(1).unwrap_or_default()) }),
        ]
        .into_iter()
        .flatten()
        .collect();
        return if bullets.is_empty() { String::new() } else { format!("# Progress and Reports\n\n{}", bullets.join("\n")) };
    }
    // `String.replace` with a string pattern-free regex: the first match of each, in turn.
    let mut out = lead;
    for re in [&*LEAD_IDENTITY_LINE, &*LEAD_PROGRESS_PASSAGE, &*LEAD_REPORT_PASSAGE] {
        if let Some(range) = re.find(&out) {
            out.replace_range(range, "");
        }
    }
    out
}

/// `buildAgentModeContent`'s `part`; an unknown name reads as `conduct`.
pub fn build_agent_mode_content(
    files: &dyn PromptFiles,
    plugin_root: &Path,
    part: &str,
    omit_tools: &[String],
    allow_tools: Option<&[String]>,
    owner_is_agent: bool,
) -> String {
    let heading = if part == "mixy" { "# Your Role\n\n" } else { "" };
    let raw = read_optional(files, &agent_mode_file(plugin_root, part));
    let body = omit_tool_routes(&raw, omit_tools, allow_tools, owner_is_agent);
    if body.is_empty() { String::new() } else { format!("{heading}{body}") }
}

/// `buildAgentRoleContent`.
pub fn build_agent_role_content(files: &dyn PromptFiles, plugin_root: &Path) -> String {
    read_optional(files, &agent_role_file(plugin_root))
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
    let previous = build_base_rules(&LiveFiles, plugin_root, &previous_provider, previous_model, &omit(previous_model), allow.as_deref(), owner_is_agent);
    let next = build_base_rules(&LiveFiles, plugin_root, &provider, &model, &omit(&model), allow.as_deref(), owner_is_agent);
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

    #[test]
    fn editing_guidance_requires_either_edit_tool() {
        let plugin_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src");
        let shared = |omit: &[String]| build_shared_tool_content(&LiveFiles, &plugin_root, omit, None, true);
        let read_only = shared(&["edit".into(), "apply_patch".into()]);
        let edit = shared(&["apply_patch".into()]);
        let patch = shared(&["edit".into()]);
        for rule in ["# Editing", "Target text comes", "A reported success", "Write no comment"] {
            assert!(!read_only.contains(rule), "read-only agent still sees {rule}");
            assert!(edit.contains(rule) && patch.contains(rule), "missing editing guidance: {rule}");
        }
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
            build_shared_tool_content(&LiveFiles, &plugin_root, &omit, allow.as_deref(), false)
        };
        assert!(shared(&[], None).contains(rule), "a session whose catalog holds worktree reads the rule");
        assert!(shared(&[], Some(&["read", "shell", "worktree"])).contains(rule));
        assert!(!shared(&["worktree"], None).contains(rule), "Git feature off: the tool is denied, the rule goes");
        assert!(!shared(&[], Some(&["read", "shell"])).contains(rule), "an allowlist without worktree drops the rule");
        let raw = read_markdown_directory(&LiveFiles, &plugin_root.join("rules").join("shared"));
        assert!(
            split_lines(&raw).iter().all(|line| marker_tools(line).is_none_or(|tools| !tools.iter().any(|tool| tool == "git"))),
            "no rule is marked for git"
        );
    }

    #[test]
    fn bundled_lead_splits_progress_between_coding_and_agent_modes() {
        let plugin_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../src");
        for include_lead_brief in [true, false] {
            let common = build_lead_role_content(&LiveFiles, &plugin_root, include_lead_brief, LeadPart::Common);
            let coding = build_lead_role_content(&LiveFiles, &plugin_root, include_lead_brief, LeadPart::Coding);
            let agent = build_lead_role_content(&LiveFiles, &plugin_root, include_lead_brief, LeadPart::Agent);

            assert!(!common.is_empty(), "bundled LEAD.md was not read");
            assert!(!common.contains("Before your first tool call"), "coding progress stayed in common (include_lead_brief={include_lead_brief}): {common}");
            assert!(!common.contains("narration or plan repeats."), "coding progress tail stayed in common: {common}");
            assert!(!common.contains(AGENT_MODE_PROGRESS));

            assert!(coding.contains("Before your first tool call"), "coding progress missing from coding part: {coding}");
            assert!(coding.contains("Never files read, per-call narration or plan repeats."), "coding progress tail missing from coding part: {coding}");
            assert!(!coding.contains(AGENT_MODE_PROGRESS));

            assert!(agent.contains(AGENT_MODE_PROGRESS), "bot replacement missing from agent part: {agent}");
            assert!(!agent.contains("Before your first tool call"), "coding progress leaked into agent part: {agent}");
            assert!(!agent.contains("narration or plan repeats."));
        }
    }

    #[test]
    fn missing_lead_progress_paragraph_falls_back_with_one_warning() {
        use mixdog_core_prompt::prompt::source_files::{Entry, InstructionHead, RepositoryRoot};

        struct StubLead(&'static str);
        impl PromptFiles for StubLead {
            fn read(&self, _: &Path) -> Option<Vec<u8>> {
                Some(self.0.as_bytes().to_vec())
            }
            fn exists(&self, _: &Path) -> bool {
                true
            }
            fn entries(&self, _: &Path) -> Option<Vec<Entry>> {
                None
            }
            fn repository_root(&self, _: &str) -> RepositoryRoot {
                None
            }
            fn instruction_head(&self, _: &Path, _: Option<&Path>) -> InstructionHead {
                InstructionHead::NotAFile
            }
        }

        const BODY: &str = "- Custom progress wording that does not match.";
        const RAW: &str = "# Lead\n\n- You are Mixdog, a coding agent.\n- Custom progress wording that does not match.\n";
        let files = StubLead(RAW);
        LEAD_PROGRESS_MISSING_WARNED.store(false, Ordering::Relaxed);
        let (lines, _capture) = mixdog_rt::node_log::capture();

        let common = build_lead_role_content(&files, Path::new("/plugin"), false, LeadPart::Common);
        let coding = build_lead_role_content(&files, Path::new("/plugin"), false, LeadPart::Coding);
        let agent = build_lead_role_content(&files, Path::new("/plugin"), false, LeadPart::Agent);
        let agent_again = build_lead_role_content(&files, Path::new("/plugin"), false, LeadPart::Agent);

        assert!(common.contains(BODY), "unmatched paragraph must remain intact in common: {common}");
        assert!(coding.is_empty(), "coding part must not invent a progress bullet when unmatched: {coding}");
        assert!(agent.contains(AGENT_MODE_PROGRESS), "bot part must still receive AGENT_MODE_PROGRESS: {agent}");
        assert_eq!(agent, agent_again);

        let warnings: Vec<String> =
            lines.lock().unwrap().iter().map(|(_, _, line)| line.clone()).filter(|line| line.contains("LEAD_PROGRESS_PASSAGE")).collect();
        assert_eq!(warnings.len(), 1, "expected one warning logged once, got {warnings:?}");
    }
}
