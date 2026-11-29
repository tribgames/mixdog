//! The connector merges a start recorded (`connector-merge-pending.json`, `connector-merge-migration.mjs`): the servers of
//! each catalog connector merged into one, and how a store that names a merged-away server names the surviving one. The
//! migration rewrites every store it may; one it leaves as it is because it is reached through a link keeps the record,
//! and the runtime reads that store, and only a store reached through a link, through it (`crate::permissions`,
//! `crate::hook_bus::config`). A store read normally was rewritten and is read as it is, record or no record.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::path::Path;

use mixdog_js::JsRegex;
use mixdog_js::js_trim;
use mixdog_rt::InLane;
use mixdog_statefile::WriteLane;
use serde_json::Map;
use serde_json::Value;

use crate::hooks::config_report;
use crate::permissions::Permission;
use crate::permissions::Policy;

/// `connector-merge-migration.mjs` `PENDING_MERGE_FILE`, under the data dir.
pub const PENDING_FILE: &str = "connector-merge-pending.json";

/// A merged connector: the surviving server and every server merged into it, the surviving
/// one first, then the others lowest-numbered first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    pub from: Vec<String>,
}

/// The groups of a pending record, `None` unless it is the `{ merged: [{ name, from: [server…] }…] }` a start writes
/// (`validGroup` for every group): a record of any other shape is no proof of what was merged.
pub fn groups_of(document: &Value) -> Option<Vec<Group>> {
    let groups = document.get("merged")?.as_array()?;
    groups
        .iter()
        .map(|group| {
            let name = group.get("name")?.as_str()?;
            let from = group.get("from")?.as_array()?.iter().map(|s| s.as_str().map(str::to_owned)).collect::<Option<_>>()?;
            Some(Group { name: name.to_owned(), from })
        })
        .collect()
}

/// What Settings answers for an edit of a policy reached through a link while the merge record does not read.
pub const HELD_POLICY: &str = "connector-merge-pending.json does not read: this policy is kept through a link and may name a connector merged since, so every connector is shown off and it cannot be edited until that record reads again.";

/// The record as a pending file holds it.
pub fn record(groups: &[Group]) -> Value {
    let merged = groups.iter().map(|Group { name, from }| serde_json::json!({ "name": name, "from": from })).collect();
    Value::Object(Map::from_iter([("merged".to_owned(), Value::Array(merged))]))
}

/// What the pending record holds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Merges {
    /// The groups it maps; none without a record.
    Groups(Vec<Group>),
    /// A record that exists but does not read, parse or hold groups: what it maps is unknown, so a policy read through it
    /// fails closed. It is read again at the next read, changed or not.
    Unreadable,
}

impl Default for Merges {
    fn default() -> Self {
        Self::Groups(Vec::new())
    }
}

impl Merges {
    /// `policy` read through the record: every merged-away server it names mapped onto the surviving one; `None` while
    /// the record does not read, when no connector may be judged on.
    pub fn policy(&self, policy: Policy) -> Option<Policy> {
        match self {
            Self::Groups(groups) => Some(map_policy(&policy, groups).unwrap_or(policy)),
            Self::Unreadable => None,
        }
    }
}

/// The pending record at `path`, read in place.
pub fn read_merges<L: WriteLane>(lane: &InLane<L>, path: &Path) -> Merges {
    match mixdog_statefile::peek(lane, path, None) {
        Ok(mixdog_statefile::Peek::Absent) => Merges::Groups(Vec::new()),
        Ok(mixdog_statefile::Peek::Value(document)) => groups_of(&document).map_or(Merges::Unreadable, Merges::Groups),
        Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => Merges::Groups(Vec::new()),
        _ => Merges::Unreadable,
    }
}

fn named(policy: &Policy, server: &str) -> bool {
    policy.off.contains(server) || policy.allow.as_ref().is_some_and(|allow| allow.contains(server)) || policy.tools.contains_key(server)
}

/// The policy with every merged-away server mapped onto its surviving one; `None` when it
/// names none (`mapMergedConnectorPolicy`). The merged connector is on or off as the
/// surviving server was when the policy names it, else as the lowest-numbered one it names;
/// per-tool entries move to the surviving name, the surviving server's own first, those of a
/// server that was off dropped when the connector stays on.
pub fn map_policy(policy: &Policy, groups: &[Group]) -> Option<Policy> {
    let mut current = policy.clone();
    let mut changed = false;
    for Group { name, from } in groups {
        if !from.iter().filter(|server| *server != name).any(|server| named(&current, server)) {
            continue;
        }
        let live: Vec<&String> = from.iter().filter(|server| current.enabled(server)).collect();
        let first = from.iter().find(|server| named(&current, server)).expect("a merged-away server is named");
        let on = current.enabled(first);
        let mut off: BTreeSet<String> = current.off.iter().filter(|server| !from.contains(server)).cloned().collect();
        let mut allow: Option<BTreeSet<String>> = current.allow.as_ref().map(|allow| allow.iter().filter(|server| !from.contains(server)).cloned().collect());
        match &mut allow {
            Some(allow) if on => {
                allow.insert(name.clone());
            }
            None if !on => {
                off.insert(name.clone());
            }
            _ => {}
        }
        let mut tools = current.tools.clone();
        for server in from {
            tools.remove(server);
        }
        let sources: Vec<&String> = if on { live } else { from.iter().collect() };
        let mut moved: BTreeMap<String, Permission> = BTreeMap::new();
        for server in std::iter::once(name).chain(sources.iter().copied().filter(|id| *id != name)) {
            if !sources.contains(&server) {
                continue;
            }
            for (tool, permission) in current.tools.get(server).into_iter().flatten() {
                moved.entry(tool.clone()).or_insert(*permission);
            }
        }
        if !moved.is_empty() {
            tools.insert(name.clone(), moved);
        }
        current = Policy { allow, off, tools };
        changed = true;
    }
    changed.then_some(current)
}

/// Each merged-away server and the server it now is.
pub type Renames = Vec<(String, String)>;

/// The renames of `groups`. `new Map(entries)`: a later entry for the same server replaces the value in place.
pub fn renames(groups: &[Group]) -> Renames {
    let mut renames: Renames = Vec::new();
    for Group { name, from } in groups {
        for gone in from.iter().filter(|server| *server != name) {
            match renames.iter_mut().find(|(server, _)| server == gone) {
                Some(entry) => entry.1 = name.clone(),
                None => renames.push((gone.clone(), name.clone())),
            }
        }
    }
    renames
}

/// JS `escapeRegExp`.
fn escape_reg_exp(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if ".*+?^${}()|[]\\".contains(c) {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// A tool identifier or pattern (`mcp__a__x`, `^mcp__a__.*$`, `Bash|mcp__a__x`) with each
/// `mcp__<merged-away>` alternative renamed (`renameToolPattern`).
fn rename_tool_pattern(value: &str, renames: &Renames) -> String {
    let mut next = value.to_owned();
    for (gone, name) in renames {
        let pattern = format!(r"(^|\|)(\^?)mcp__{}(?=__|(?![A-Za-z0-9_-]))", escape_reg_exp(gone));
        let identifier = JsRegex::new(&pattern, "").expect("an escaped name is a literal");
        next = identifier.replace_all_with(&next, |caps| format!("{}{}mcp__{name}", caps.get(1).unwrap_or(""), caps.get(2).unwrap_or("")));
    }
    next
}

/// A condition `Tool(arguments)`: only the tool part is an identifier (`renameCondition`).
fn rename_condition(value: &str, renames: &Renames) -> String {
    match value.find('(') {
        None => rename_tool_pattern(value, renames),
        Some(open) => rename_tool_pattern(&value[..open], renames) + &value[open..],
    }
}

/// Renames a string field of `owner`; true when it changed.
fn rename_field(owner: &mut Map<String, Value>, key: &str, renames: &Renames, rename: fn(&str, &Renames) -> String) -> bool {
    let Some(Value::String(text)) = owner.get(key) else { return false };
    let next = rename(text, renames);
    if next == *text {
        return false;
    }
    owner.insert(key.to_owned(), Value::String(next));
    true
}

fn rename_handler(hook: &mut Value, renames: &Renames) -> bool {
    let Some(hook) = hook.as_object_mut() else { return false };
    let mut changed = false;
    if hook.get("type").and_then(Value::as_str) == Some("mcp_tool") {
        let surviving = hook.get("server").and_then(Value::as_str).and_then(|server| {
            let server = js_trim(server);
            renames.iter().find(|(gone, _)| gone == server).map(|(_, name)| name.clone())
        });
        if let Some(name) = surviving {
            hook.insert("server".into(), Value::String(name));
            changed = true;
        }
        changed |= rename_field(hook, "tool", renames, rename_tool_pattern);
    }
    changed | rename_field(hook, "if", renames, rename_condition)
}

/// The legacy rule list of a hooks document, as `normalizeRules` finds it.
fn rules_mut(document: &mut Value) -> Option<&mut Vec<Value>> {
    if document.is_array() {
        return document.as_array_mut();
    }
    for key in ["toolBefore", "beforeTool"] {
        if document.get(key).is_some_and(Value::is_array) {
            return document.get_mut(key).and_then(Value::as_array_mut);
        }
    }
    document.pointer_mut("/hooks/toolBefore").and_then(Value::as_array_mut)
}

/// Renames the tool identifiers of a hooks document in place; true when any changed
/// (`renameInHooks`).
pub fn rename_in_hooks(document: &mut Value, renames: &Renames) -> bool {
    let mut changed = false;
    if config_report(document).standard {
        for groups in document["hooks"].as_object_mut().into_iter().flat_map(|hooks| hooks.values_mut()) {
            for group in groups.as_array_mut().into_iter().flatten() {
                let Some(group) = group.as_object_mut() else { continue };
                changed |= rename_field(group, "matcher", renames, rename_tool_pattern);
                changed |= rename_field(group, "if", renames, rename_condition);
                for hook in group.get_mut("hooks").and_then(Value::as_array_mut).into_iter().flatten() {
                    changed |= rename_handler(hook, renames);
                }
            }
        }
    } else {
        for rule in rules_mut(document).into_iter().flatten() {
            let Some(rule) = rule.as_object_mut() else { continue };
            changed |= rename_field(rule, "tool", renames, rename_tool_pattern);
            changed |= rename_field(rule, "name", renames, rename_tool_pattern);
            changed |= rename_field(rule, "if", renames, rename_condition);
        }
    }
    changed
}
