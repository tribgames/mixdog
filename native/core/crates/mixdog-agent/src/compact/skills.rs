//! The skills a conversation loaded, across a compaction: a text stays with the load the tail keeps, those loaded last come
//! back as they are on disk within their room, and one line names every other skill and asks for its reload.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use mixdog_core_api::domain::provider::{Content, ToolCall};
use mixdog_js::js_trim;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::estimate::MessageMeter;
use super::file_restore::RestoreTime;
use super::messages::call_arguments;
use crate::message::{AgentMessage, Source, ToolKind};
use crate::native_search::NativeDefinitions;
use crate::skill_update::latest_skill_bodies;

const LOADED: &str = "Loaded skill: ";
const LOADED_BUILTIN: &str = "Loaded built-in skill: ";
const GONE: &str = "its instructions are no longer in this conversation. Load it again with the Skill tool before any work it covers.";
/// The compactions in a row that carry a skill's text with nothing loading it again. Nothing in a conversation tells whether
/// the work still follows it; after these a line asks for its reload.
const MAX_CARRIED: u64 = 3;
/// In a restored text's `meta`: how many compactions have carried it.
const CARRIED: &str = "carried";
const RESTORED_LOAD: &str = "skill-restore-";

/// The current delivery after enablement and scope checks. Preview resolves the body but leaves `result` unset so
/// existing native payloads are not rewritten.
pub struct CurrentSkill {
    pub body: String,
    pub result: Option<CurrentSkillResult>,
}

pub struct CurrentSkillResult {
    pub summary: String,
    pub native: Option<Value>,
}

#[async_trait]
pub trait CurrentSkills: Send + Sync {
    async fn resolve(&self, name: &str, preview: bool) -> Result<Option<CurrentSkill>, String>;

    /// Activate dependencies only when the host has adopted the kept body.
    async fn activate(&self, _name: &str, _body: &str) -> Result<(), String> {
        Ok(())
    }
}

fn reload_line(names: &[&str]) -> AgentMessage {
    crate::message_row::message_of(&json!({
        "role": "user",
        "content": format!(
            "[mixdog-runtime] Skills used earlier whose instructions are no longer in this conversation: {}. Reload each applicable one with `Skill` before work it covers.",
            names.join(", ")
        ),
        // Up to 1.5.10 a row named one skill, and those versions read only `skill`: the one loaded last.
        "meta": { "skill": names.last(), "skills": names, "source": "compact-skill-reload", "synthetic": true },
    }))
    .expect("runtime skill row")
}

/// The skills a reload line names.
fn reload_names(row: &AgentMessage) -> Vec<&str> {
    let meta = row.stored.as_ref().filter(|_| row.source == Some(Source::CompactSkillReload)).and_then(|row| row.get("meta"));
    let Some(meta) = meta else { return Vec::new() };
    match meta.get("skills").and_then(Value::as_array) {
        Some(names) => names.iter().filter_map(Value::as_str).collect(),
        None => meta.get("skill").and_then(Value::as_str).into_iter().collect(),
    }
}

fn skill_name(call: &ToolCall) -> String {
    js_trim(call_arguments(&call.arguments).get("name").and_then(Value::as_str).unwrap_or_default()).to_owned()
}

fn is_loader(call: &ToolCall) -> bool {
    matches!(call.name.as_str(), "Skill" | "skill_view")
}

fn set_result(message: &mut AgentMessage, summary: String, native: Option<Value>) {
    message.message.content = Content::Text(summary.into());
    message.message.native_tool_search = native;
}

fn successful_load(message: &AgentMessage, legacy: bool) -> bool {
    message.message.native_tool_search.is_some() || {
        let text = message.text();
        text.starts_with(LOADED) || text.starts_with(LOADED_BUILTIN) || (legacy && !message.message.is_error && js_trim(&text).starts_with("<skill>"))
    }
}

/// The result of a load whose instructions did not stay; it opens as `summary` does, by which a load is known, and keeps what
/// that says of the tools.
fn gone_result(name: &str, summary: &str) -> String {
    let lead = if summary.starts_with(LOADED_BUILTIN) { LOADED_BUILTIN } else { LOADED };
    let tools = summary.find('\n').filter(|_| summary.starts_with(lead)).map_or("", |at| &summary[at..]);
    format!("{lead}{name}, but {GONE}{tools}")
}

fn times_carried(body: &AgentMessage) -> u64 {
    body.stored.as_ref().and_then(|row| row.get("meta")?.get(CARRIED)?.as_u64()).unwrap_or_default()
}

fn restored_body(skill: &CurrentSkill, carried: u64) -> AgentMessage {
    crate::message_row::message_of(&json!({ "role": "user", "content": skill.body, "meta": { "source": "skill", CARRIED: carried } })).expect("skill row")
}

/// One step that loads again those of `skills` whose load told of tools: their definitions stand in its results.
fn restored_loads(skills: &[(&str, &CurrentSkill)]) -> Vec<AgentMessage> {
    let mut definitions = NativeDefinitions::default();
    let (mut calls, mut results) = (Vec::new(), Vec::new());
    for (name, skill) in skills {
        let Some(result) = skill.result.as_ref().filter(|result| result.native.is_some() || result.summary.contains('\n')) else { continue };
        let digest = Sha256::digest(name.as_bytes()).iter().take(12).map(|byte| format!("{byte:02x}")).collect::<String>();
        let id = format!("{RESTORED_LOAD}{digest}");
        let mut row = AgentMessage::tool_text(&id, &result.summary, ToolKind::Normal);
        row.message.native_tool_search = result.native.clone().and_then(|native| definitions.take_new(native));
        calls.push(ToolCall { id, name: "Skill".to_owned(), arguments: json!({ "name": name }), native_type: None });
        results.push(row);
    }
    if calls.is_empty() {
        return Vec::new();
    }
    let mut step = AgentMessage::assistant("", calls);
    step.source = Some(Source::CompactSkillRestore);
    std::iter::once(step).chain(results).collect()
}

/// A row of the step an earlier compaction wrote to load skills again: the next one writes its own.
pub(super) fn is_restored_load(message: &AgentMessage) -> bool {
    let restored = |id: &str| id.starts_with(RESTORED_LOAD);
    message.tool_call_id().is_some_and(restored) || (!message.tool_calls().is_empty() && message.tool_calls().iter().all(|call| restored(&call.id)))
}

/// The skill each loader call of `messages` names, and whether the older viewer was called.
fn loader_calls(messages: &[AgentMessage]) -> HashMap<String, (String, bool)> {
    let calls = messages.iter().flat_map(|m| m.tool_calls()).filter(|call| is_loader(call));
    calls.map(|call| (call.id.clone(), (skill_name(call), call.name == "skill_view"))).collect()
}

struct LoadedSkill {
    name: String,
    /// The compactions that carried its text since it was last loaded; `None` where a line stands for it.
    carried: Option<u64>,
}

pub(super) struct SkillState {
    /// `None` for a skill that is gone; one that could not be read in time is not here.
    current: HashMap<String, Option<CurrentSkill>>,
    /// Every skill loaded so far, by its latest load.
    loaded: Vec<LoadedSkill>,
    /// The names of those whose text the rebuild brings back beside its tail.
    restored: Vec<String>,
}

impl SkillState {
    pub(super) async fn read(live: &[AgentMessage], resolver: Option<&dyn CurrentSkills>, preview: bool, time: &RestoreTime) -> Self {
        let mut loaded: Vec<LoadedSkill> = Vec::new();
        let mut load = |name: &str, carried: Option<u64>| {
            loaded.retain(|existing| existing.name != name);
            loaded.push(LoadedSkill { name: name.to_owned(), carried });
        };
        let mut calls = HashMap::new();
        for message in live {
            for name in reload_names(message) {
                load(name, None);
            }
            calls.extend(message.tool_calls().iter().filter(|call| is_loader(call)).map(|call| (call.id.as_str(), call)));
            if let Some(call) = message.tool_call_id().and_then(|id| calls.get(id))
                && successful_load(message, call.name == "skill_view")
            {
                let name = skill_name(call);
                if !name.is_empty() {
                    load(&name, Some(0));
                }
            }
            for body in latest_skill_bodies(std::slice::from_ref(message)) {
                load(&body.name, Some(times_carried(message)));
            }
        }
        let mut current = HashMap::new();
        if let Some(resolver) = resolver {
            for skill in &loaded {
                match time.within(resolver.resolve(&skill.name, preview)).await {
                    Some(Ok(found)) => drop(current.insert(skill.name.clone(), found)),
                    Some(Err(error)) => tracing::warn!(skill = %skill.name, %error, "could not read a skill for the compaction"),
                    None => tracing::warn!(skill = %skill.name, "a skill was not read in time for the compaction"),
                }
            }
        }
        Self { current, loaded, restored: Vec::new() }
    }

    /// Keep execution call/result pairing, but don't carry stale instructions, reload reminders,
    /// or native definitions from a skill whose current delivery has changed.
    pub(super) fn reconcile_tail(&self, tail: &mut Vec<AgentMessage>) {
        tail.retain_mut(|m| {
            if matches!(m.source, Some(Source::CompactSkillReload | Source::CompactSkillWindow | Source::SkillUpdateNotice)) {
                return false;
            }
            let Some(body) = latest_skill_bodies(std::slice::from_ref(m)).pop() else { return true };
            match self.current.get(&body.name) {
                Some(None) => return false,
                Some(Some(skill)) if skill.body != body.body => *m = AgentMessage::sourced(Source::Skill, skill.body.clone()),
                _ => {}
            }
            true
        });
        let calls = loader_calls(tail);
        let held = self.held(tail);
        let mut definitions = NativeDefinitions::held(&self.restored_rows());
        for message in tail.iter_mut() {
            if let Some((name, legacy)) = message.tool_call_id().and_then(|id| calls.get(id))
                && !name.is_empty()
                && successful_load(message, *legacy)
            {
                match self.current.get(name) {
                    Some(None) => set_result(
                        message,
                        format!(
                            "Skill \"{name}\" is no longer available in this session (switched off, removed, or outside this project's scope); its instructions and tools are not active."
                        ),
                        None,
                    ),
                    // Older viewers could return the instructions inline rather than a separate body.
                    Some(Some(_)) if *legacy && self.whole_inline(name, message) => {}
                    None if js_trim(&message.text()).starts_with("<skill>") => {}
                    current => {
                        let result = current.and_then(Option::as_ref).and_then(|current| current.result.as_ref());
                        let native = result.map_or_else(|| message.message.native_tool_search.clone(), |result| result.native.clone());
                        if !held.contains(name) {
                            let summary = gone_result(name, &result.map_or_else(|| message.text(), |result| result.summary.clone()));
                            set_result(message, summary, native);
                        } else if let Some(result) = result {
                            set_result(message, result.summary.clone(), native);
                        }
                    }
                }
            }
            message.message.native_tool_search = message.message.native_tool_search.take().and_then(|payload| definitions.take_new(payload));
        }
    }

    /// The skills whose instructions stand in the rebuild: those restored, and those `tail` holds.
    fn held(&self, tail: &[AgentMessage]) -> HashSet<String> {
        self.in_tail(tail).into_iter().chain(self.restored.iter().cloned()).collect()
    }

    /// The skills whose instructions stand in `tail`: as a message of their own, or whole in an older viewer's result.
    fn in_tail(&self, tail: &[AgentMessage]) -> HashSet<String> {
        let calls = loader_calls(tail);
        let inline = tail.iter().filter_map(|m| {
            let (name, legacy) = calls.get(m.tool_call_id()?)?;
            (*legacy && self.whole_inline(name, m)).then(|| name.clone())
        });
        latest_skill_bodies(tail).into_iter().map(|body| body.name).chain(inline).collect()
    }

    fn whole_inline(&self, name: &str, result: &AgentMessage) -> bool {
        matches!(self.current.get(name), Some(Some(skill)) if js_trim(&skill.body) == js_trim(&result.text()))
    }

    /// Chooses the skills whose current text goes on, latest loaded first: whole or not at all, within `room` tokens. One that
    /// `tail` holds itself needs no room, and one that was only a line, or that [`MAX_CARRIED`] compactions carried with no load
    /// of it since, is not among them.
    pub(super) fn restore_within(&mut self, room: u64, tail: &[AgentMessage], meter: &MessageMeter<'_>) {
        let in_tail = self.in_tail(tail);
        let mut left = room;
        self.restored.clear();
        for skill in self.loaded.iter().rev().filter(|skill| !in_tail.contains(&skill.name)) {
            let Some(current) = self.current.get(&skill.name).and_then(Option::as_ref) else { continue };
            let Some(carried) = skill.carried.filter(|carried| *carried < MAX_CARRIED) else { continue };
            let mut rows = vec![restored_body(current, carried + 1)];
            rows.extend(restored_loads(&[(skill.name.as_str(), current)]));
            let cost = meter.compact_messages(&rows);
            if cost <= left {
                left -= cost;
                self.restored.push(skill.name.clone());
            }
        }
    }

    pub(super) fn restores_any(&self) -> bool {
        !self.restored.is_empty()
    }

    /// The rows of the restored skills: each text, then one step with the loads of those that bring tools.
    pub(super) fn restored_rows(&self) -> Vec<AgentMessage> {
        let kept: Vec<(&LoadedSkill, &CurrentSkill)> = self
            .loaded
            .iter()
            .filter(|skill| self.restored.contains(&skill.name))
            .filter_map(|skill| Some((skill, self.current.get(&skill.name)?.as_ref()?)))
            .collect();
        let mut rows: Vec<AgentMessage> = kept.iter().map(|(skill, current)| restored_body(current, skill.carried.unwrap_or_default() + 1)).collect();
        rows.extend(restored_loads(&kept.iter().map(|(skill, current)| (skill.name.as_str(), *current)).collect::<Vec<_>>()));
        rows
    }

    /// The row naming every skill loaded so far whose text neither `tail` nor the restored rows hold. A name stays for as long
    /// as the skill does: work it covers would otherwise go on without its rules.
    pub(super) fn reload_line(&self, tail: &[AgentMessage]) -> Option<AgentMessage> {
        let held = self.held(tail);
        let names = self.loaded.iter().map(|skill| skill.name.as_str());
        let gone: Vec<&str> = names.filter(|name| !held.contains(*name) && !matches!(self.current.get(*name), Some(None))).collect();
        (!gone.is_empty()).then(|| reload_line(&gone))
    }
}
