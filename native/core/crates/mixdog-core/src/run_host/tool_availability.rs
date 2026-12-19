use std::collections::HashMap;
use std::collections::HashSet;

use mixdog_core_api::ids::ThreadId;
use mixdog_core_config::config::harness::is_automatic_bridge_tool;
use mixdog_core_ports::ports::gate::connector_policy_agent;
use mixdog_core_session::session::thread_switches::merge_deferred_delta;
use mixdog_js::js_trim;
use mixdog_store::agent_mode::session_mode_of;
use mixdog_store::schema::record::Header;
use mixdog_tools::policy::ConnectorPermissions;
use mixdog_tools::policy::surface::SessionClass;
use serde_json::Value;
use serde_json::json;

use super::route_surface::is_agent_owner;
use super::tool_pool::model_surface::workflow_disallows_agent_tool;
use super::tool_surface::clean;
use super::workflow_surface::denials::reaction_disabled;

/// `FEATURE_GATED_TOOL_NAMES`: every tool a settings gate of `featureDisallowedToolsFor` can deny.
pub const FEATURE_GATED_TOOL_NAMES: [&str; 15] = [
    "web_search",
    "web_fetch",
    "memory",
    "recall",
    "worktree",
    "browser",
    "browser_devtools",
    "computer",
    "terminal",
    "office",
    "media",
    "tidy",
    "visualize",
    "explore",
    "react",
];

/// What moved: the tools a gate opened and the ones it closed, among those the thread can show.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Moved {
    pub added: Vec<String>,
    pub removed: Vec<String>,
}

struct Gates {
    /// The live gate list restricted to gated tools plus active harness-disabled tools, each once, in order.
    live: Vec<String>,
    /// Active non-automatic tools disabled by `harness.json` `disabledTools`, each once, in order.
    harness: Vec<String>,
    disallowed: Vec<String>,
    closed: Vec<String>,
    opened: Vec<String>,
}

/// `(list || []).map(String)`.
fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map(|items| items.iter().map(mixdog_js::value_to_string).collect()).unwrap_or_default()
}

fn contains_ci(list: &[String], target: &str) -> bool {
    list.iter().any(|item| item.eq_ignore_ascii_case(target))
}

/// Normalizes `raw` harness-disabled names (trimmed, deduplicated case-insensitively, excluding
/// automatic bridge tools and internal `local_fetch`/`image_fetch` aliases).
pub(crate) fn normalized_harness_tools(raw: &[String]) -> Vec<String> {
    let mut harness = Vec::new();
    for item in raw {
        let name = js_trim(item);
        if name.is_empty() || is_automatic_bridge_tool(name) || matches!(name, "local_fetch" | "image_fetch") {
            continue;
        }
        if !contains_ci(&harness, name) {
            harness.push(name.to_owned());
        }
    }
    harness
}

/// Returns the sorted subset of `harness_disabled` owned by the harness (excluding any tool in `independent`).
pub(crate) fn owned_harness_tools(harness_disabled: &[String], independent: &[String]) -> Vec<String> {
    let mut owned: Vec<String> = normalized_harness_tools(harness_disabled).into_iter().filter(|name| !contains_ci(independent, name)).collect();
    owned.sort();
    owned
}

/// Sorted, deduplicated lowercase view for set equality comparisons of `harnessDisabledTools`.
pub(crate) fn sorted_lower_names(names: &[String]) -> Vec<String> {
    let mut out: Vec<String> = names.iter().map(|name| name.to_lowercase()).collect();
    out.sort();
    out.dedup();
    out
}

/// `feature_only` excludes `harness.json` `disabledTools` (it contains feature gates, env-disabled
/// `Skill`, and `noFileEdits` file-write tools). `harness_disabled` is stamped into
/// `harnessDisabledTools` only when the harness itself owns the denial (already in prior
/// `harnessDisabledTools`, or not previously disallowed) and no independent gate denies it, so
/// pre-existing independent/retired denials are never adopted or later reopened.
fn gates(session: &Header, feature_only: &[String], file_write: &[String], harness_disabled: &[String]) -> Gates {
    let gated = |name: &str| FEATURE_GATED_TOOL_NAMES.contains(&name) || file_write.iter().any(|tool| tool == name);
    let requested_harness = normalized_harness_tools(harness_disabled);
    let previous_harness = strings(session.get("harnessDisabledTools"));
    let disallowed = strings(session.get("disallowedTools"));
    // Denials that are not harness/settings toggles: the caller's, class-denied tools,
    // `react` outside a bot chat, workflow-disallowed `agent`, and env-disabled `Skill`.
    let owner_is_agent = is_agent_owner(&Value::Object(session.clone()));
    let class = SessionClass::from_flags(owner_is_agent, session_mode_of(session) == "agent", false);
    let mut fixed: HashSet<String> = strings(session.get("callerDisallowedTools")).into_iter().map(|name| name.to_lowercase()).collect();
    fixed.extend(class.policy().denied_tools.iter().map(|name| name.to_lowercase()));
    if reaction_disabled(session, owner_is_agent) {
        fixed.insert("react".to_owned());
    }
    if session.get("workflow").is_some_and(|workflow| workflow_disallows_agent_tool(workflow, session_mode_of(session) == "agent")) {
        fixed.insert("agent".to_owned());
    }
    if contains_ci(feature_only, "Skill") {
        fixed.insert("skill".to_owned());
    }
    let mut live: Vec<String> = Vec::new();
    for name in feature_only {
        if gated(name.as_str()) && !contains_ci(&live, name) {
            live.push(name.clone());
        }
    }
    for name in &requested_harness {
        if !contains_ci(&live, name) {
            live.push(name.clone());
        }
    }
    let harness: Vec<String> = requested_harness
        .into_iter()
        .filter(|name| {
            !fixed.contains(&name.to_lowercase())
                && !contains_ci(feature_only, name)
                && (contains_ci(&previous_harness, name) || !contains_ci(&disallowed, name))
        })
        .collect();
    let managed = |name: &str| gated(name) || contains_ci(&previous_harness, name);
    let closed = live.iter().filter(|name| !contains_ci(&disallowed, name)).cloned().collect();
    let opened =
        disallowed.iter().filter(|name| managed(name.as_str()) && !contains_ci(&live, name) && !fixed.contains(&name.to_lowercase())).cloned().collect();
    Gates { live, harness, disallowed, closed, opened }
}

/// `knownTools(session)`: the first definition of each name in the schema and both catalogs.
fn known_tools(session: &Header) -> HashMap<String, Value> {
    let mut known = HashMap::new();
    for key in ["tools", "deferredToolCatalog", "deferredLateToolCatalog"] {
        for tool in session.get(key).and_then(Value::as_array).into_iter().flatten() {
            let name = clean(tool.get("name"));
            if !name.is_empty() {
                known.entry(name).or_insert_with(|| tool.clone());
            }
        }
    }
    known
}

/// The opened tools the thread never held: the ones whose definitions `stage_tool_availability`
/// will need (`definitionsFor(missing)`). Empty when no gate moved.
pub fn missing_definitions(session: &Header, feature_denied: &[String], file_write: &[String]) -> Vec<String> {
    missing_definitions_with_harness(session, feature_denied, file_write, &[])
}

fn find_known<'a>(known: &'a HashMap<String, Value>, name: &str) -> Option<(&'a String, &'a Value)> {
    known.get_key_value(name).or_else(|| known.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)))
}

/// [`missing_definitions`] including arbitrary `harness.json` `disabledTools`.
pub fn missing_definitions_with_harness(session: &Header, feature_denied: &[String], file_write: &[String], harness_disabled: &[String]) -> Vec<String> {
    if !session.get("tools").is_some_and(Value::is_array) {
        return Vec::new();
    }
    let gates = gates(session, feature_denied, file_write, harness_disabled);
    let known = known_tools(session);
    gates.opened.into_iter().filter(|name| find_known(&known, name).is_none()).collect()
}

/// `sessionAllowlistExcludes(session, name)`: the persisted schema allowlist leaves `name` out.
fn allowlist_excludes(session: &Header, name: &str) -> bool {
    let Some(allowed) = session.get("schemaAllowedTools").and_then(Value::as_array) else { return false };
    let wanted = name.to_lowercase();
    !allowed.iter().any(|entry| mixdog_js::value_to_string(entry).to_lowercase() == wanted)
}

pub fn stage_tool_availability(session: &mut Header, feature_denied: &[String], file_write: &[String], definitions: &[Value], now: i64) -> Option<Moved> {
    stage_tool_availability_with_harness(session, feature_denied, file_write, &[], definitions, now)
}

/// [`stage_tool_availability`] including arbitrary `harness.json` `disabledTools`.
pub fn stage_tool_availability_with_harness(
    session: &mut Header,
    feature_denied: &[String],
    file_write: &[String],
    harness_disabled: &[String],
    definitions: &[Value],
    now: i64,
) -> Option<Moved> {
    if !session.get("tools").is_some_and(Value::is_array) {
        return None;
    }
    let gates = gates(session, feature_denied, file_write, harness_disabled);
    let mut sorted = gates.live.clone();
    sorted.sort();
    session.insert("featureDeniedTools".to_owned(), json!(sorted));
    if gates.harness.is_empty() {
        session.shift_remove("harnessDisabledTools");
    } else {
        let mut sorted_harness = gates.harness.clone();
        sorted_harness.sort();
        session.insert("harnessDisabledTools".to_owned(), json!(sorted_harness));
    }
    if gates.closed.is_empty() && gates.opened.is_empty() {
        return None;
    }
    let mut known = known_tools(session);
    let missing: Vec<&String> = gates.opened.iter().filter(|name| find_known(&known, name).is_none()).collect();
    let fresh: Vec<Value> = if missing.is_empty() {
        Vec::new()
    } else {
        definitions
            .iter()
            .filter(|tool| {
                let candidate = clean(tool.get("name"));
                missing.iter().any(|name| name.eq_ignore_ascii_case(&candidate))
            })
            .cloned()
            .collect()
    };
    for tool in &fresh {
        known.entry(clean(tool.get("name"))).or_insert_with(|| tool.clone());
    }
    if !fresh.is_empty() {
        let mut late = session.get("deferredLateToolCatalog").and_then(Value::as_array).cloned().unwrap_or_default();
        late.extend(fresh);
        session.insert("deferredLateToolCatalog".to_owned(), Value::Array(late));
    }
    let opened_set: HashSet<&String> = gates.opened.iter().collect();
    let mut next: Vec<String> = gates.disallowed.iter().filter(|name| !opened_set.contains(name)).cloned().collect();
    next.extend(gates.closed.iter().map(|name| find_known(&known, name).map_or_else(|| name.clone(), |(canonical, _)| canonical.clone())));
    session.insert("disallowedTools".to_owned(), json!(next));
    let resolve_visible = |name: &String| -> Option<String> {
        let (canonical, _) = find_known(&known, name)?;
        (!allowlist_excludes(session, canonical)).then(|| canonical.clone())
    };
    let added: Vec<String> = gates.opened.iter().filter_map(resolve_visible).collect();
    let removed: Vec<String> = gates.closed.iter().filter_map(resolve_visible).collect();
    let described: Vec<(String, String)> = added
        .iter()
        .map(|name| {
            let description = known.get(name).and_then(|tool| tool.get("description")).and_then(Value::as_str).unwrap_or_default();
            (name.clone(), description.to_owned())
        })
        .collect();
    merge_deferred_delta(session, &described, &removed, now);
    session.insert("promptFoldPending".to_owned(), Value::Bool(true));
    session.insert("updatedAt".to_owned(), json!(now));
    Some(Moved { added, removed })
}

pub fn stage_connector_availability(session: &mut Header, thread: &ThreadId, permissions: &dyn ConnectorPermissions, now: i64) -> Option<Moved> {
    if !session.get("tools").is_some_and(Value::is_array) {
        return None;
    }
    let known = known_tools(session);
    let agent = connector_policy_agent(session);
    let mut permitted: Vec<String> = known
        .keys()
        .filter(|name| name.starts_with("mcp__") && !permissions.disabled(&agent, name) && !permissions.project_disabled(thread, name))
        .cloned()
        .collect();
    // JavaScript's default sort: by UTF-16 code unit.
    permitted.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
    let previous: Option<Vec<String>> =
        session.get("agentConnectorTools").and_then(Value::as_array).map(|items| items.iter().map(mixdog_js::value_to_string).collect());
    session.insert("agentConnectorTools".to_owned(), json!(permitted));
    let previous = previous?;
    let added: Vec<String> = permitted.iter().filter(|name| !previous.contains(name)).cloned().collect();
    let removed: Vec<String> = previous.iter().filter(|name| !permitted.contains(name)).cloned().collect();
    if added.is_empty() && removed.is_empty() {
        return None;
    }
    let described: Vec<(String, String)> = added
        .iter()
        .map(|name| (name.clone(), known.get(name).and_then(|tool| tool.get("description")).and_then(Value::as_str).unwrap_or_default().to_owned()))
        .collect();
    merge_deferred_delta(session, &described, &removed, now);
    session.insert("updatedAt".to_owned(), json!(now));
    Some(Moved { added, removed })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// The Git feature switched off moves the `worktree` tool out of the surface, and back when it is on again; a `git`
    /// a header denied before the tool retired is no gate any more, so it opens nothing.
    #[test]
    fn the_git_feature_gates_the_worktree_tool() {
        let schema = json!({ "type": "object", "properties": {} });
        let tool = |name: &str| json!({ "name": name, "description": format!("{name}."), "inputSchema": schema });
        let mut header: Header = json!({
            "id": "s",
            "tools": [tool("shell")],
            "deferredToolCatalog": [tool("shell"), tool("worktree")],
            "disallowedTools": ["git"],
            "callerDisallowedTools": [],
        })
        .as_object()
        .cloned()
        .expect("object");
        let off = vec!["worktree".to_owned()];
        let moved = stage_tool_availability(&mut header, &off, &[], &[], 1).expect("the gate closed");
        assert_eq!(moved, Moved { added: Vec::new(), removed: vec!["worktree".to_owned()] });
        assert_eq!(header["disallowedTools"], json!(["git", "worktree"]));
        assert_eq!(header["featureDeniedTools"], json!(["worktree"]));
        let moved = stage_tool_availability(&mut header, &[], &[], &[], 2).expect("the gate opened");
        assert_eq!(moved, Moved { added: vec!["worktree".to_owned()], removed: Vec::new() });
        assert_eq!(header["disallowedTools"], json!(["git"]));
        assert!(stage_tool_availability(&mut header, &[], &[], &[], 3).is_none(), "nothing else moves");
    }

    #[test]
    fn harness_disabled_tools_close_and_reopen_without_reopening_fixed_denials() {
        let schema = json!({ "type": "object", "properties": {} });
        let tool = |name: &str| json!({ "name": name, "description": format!("{name}."), "inputSchema": schema });
        let mut header: Header = json!({
            "id": "s",
            "tools": [tool("shell"), tool("grep"), tool("Skill")],
            "deferredToolCatalog": [],
            "disallowedTools": ["find", "git"],
            "callerDisallowedTools": ["find"],
        })
        .as_object()
        .cloned()
        .expect("object");

        // Disable `grep`, mixed-case `skill`, caller-denied `find`, and retired `git`; ignore automatic `load_tool`.
        let harness = vec!["grep".to_owned(), "skill".to_owned(), "find".to_owned(), "git".to_owned(), "load_tool".to_owned()];
        let moved = stage_tool_availability_with_harness(&mut header, &[], &[], &harness, &[], 10).expect("closed");
        assert_eq!(moved, Moved { added: Vec::new(), removed: vec!["grep".to_owned(), "Skill".to_owned()] });
        assert_eq!(header["harnessDisabledTools"], json!(["grep", "skill"]), "pre-existing independent denials must not be adopted");
        assert_eq!(header["disallowedTools"], json!(["find", "git", "grep", "Skill"]));

        // Re-enable all harness tools while `Skill` remains env-denied in `feature_denied`:
        // only `grep` reopens; caller-denied `find`, retired `git`, and env-denied `Skill` stay closed.
        let feature_still_denying_skill = vec!["Skill".to_owned()];
        let moved = stage_tool_availability_with_harness(&mut header, &feature_still_denying_skill, &[], &[], &[], 20).expect("reopened");
        assert_eq!(moved, Moved { added: vec!["grep".to_owned()], removed: Vec::new() });
        assert!(header.get("harnessDisabledTools").is_none());
        assert_eq!(header["disallowedTools"], json!(["find", "git", "Skill"]));

        // Session seeded with a harness-disabled tool whose definition was never held asks for it on reopen (case-insensitively).
        let mut seeded: Header = json!({
            "id": "s2",
            "tools": [tool("read")],
            "disallowedTools": ["skill"],
            "harnessDisabledTools": ["skill"],
            "callerDisallowedTools": [],
        })
        .as_object()
        .cloned()
        .expect("object");
        assert_eq!(missing_definitions_with_harness(&seeded, &[], &[], &[]), vec!["skill"]);
        let moved = stage_tool_availability_with_harness(&mut seeded, &[], &[], &[], &[tool("Skill")], 30).expect("reopened late");
        assert_eq!(moved, Moved { added: vec!["Skill".to_owned()], removed: Vec::new() });
    }

    #[test]
    fn overlapping_preexisting_denial_is_not_adopted_or_reopened() {
        let schema = json!({ "type": "object", "properties": {} });
        let tool = |name: &str| json!({ "name": name, "description": format!("{name}."), "inputSchema": schema });
        let mut header: Header = json!({
            "id": "s",
            "tools": [tool("read"), tool("worktree")],
            "disallowedTools": ["git", "worktree", "agent"],
            "callerDisallowedTools": [],
            "workflow": { "agentsConfigured": true, "agents": [] },
        })
        .as_object()
        .cloned()
        .expect("object");

        // Adding already-denied `git`, `worktree` (feature-denied), and `agent` (workflow-denied) must not claim ownership.
        let harness = vec!["git".to_owned(), "worktree".to_owned(), "agent".to_owned()];
        let feature_only = vec!["worktree".to_owned()];
        assert!(stage_tool_availability_with_harness(&mut header, &feature_only, &[], &harness, &[], 1).is_none());
        assert!(header.get("harnessDisabledTools").is_none());

        // Removing them from `harness.json` leaves all three independent denials intact.
        assert!(stage_tool_availability_with_harness(&mut header, &feature_only, &[], &[], &[], 2).is_none());
        assert_eq!(header["disallowedTools"], json!(["git", "worktree", "agent"]));
    }

    #[test]
    fn class_denied_tools_stay_closed_and_unadopted_on_agent_sessions() {
        let mut header: Header = json!({
            "id": "t-agent",
            "owner": "agent",
            "tools": [{ "name": "read" }, { "name": "recall" }],
            "disallowedTools": ["memory"],
            "callerDisallowedTools": [],
        })
        .as_object()
        .cloned()
        .expect("object");
        let harness = vec!["memory".to_owned(), "setup".to_owned(), "goal".to_owned()];
        assert!(missing_definitions_with_harness(&header, &[], &[], &harness).is_empty());
        assert!(stage_tool_availability_with_harness(&mut header, &[], &[], &harness, &[], 1).is_some());
        assert!(header.get("harnessDisabledTools").is_none());
        // Turning `memory` back on in settings does not reopen it for a sub-agent.
        assert!(stage_tool_availability_with_harness(&mut header, &[], &[], &[], &[], 2).is_none());
    }
}
