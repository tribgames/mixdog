//! The skills a conversation loaded, across a compaction: a body stays only with the load the tail keeps, every other
//! skill becomes one line that asks for its reload.

use std::collections::{HashMap, HashSet};

use async_trait::async_trait;
use mixdog_core_api::domain::provider::{Content, ToolCall};
use mixdog_js::js_trim;
use serde_json::{Value, json};

use super::messages::call_arguments;
use crate::message::{AgentMessage, Source};
use crate::native_search::NativeDefinitions;
use crate::skill_update::latest_skill_bodies;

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

fn reload_line(name: &str) -> AgentMessage {
    crate::message_row::message_of(&json!({
        "role": "user",
        "content": format!(
            "[mixdog-runtime] Skill \"{name}\" was active earlier; its instructions are no longer in this conversation. Load it again with the Skill tool before any work it covers."
        ),
        "meta": { "skill": name, "source": "compact-skill-reload", "synthetic": true },
    }))
    .expect("runtime skill row")
}

/// The skill a reload line names.
fn reload_name(row: &AgentMessage) -> Option<&str> {
    (row.source == Some(Source::CompactSkillReload)).then_some(())?;
    row.stored.as_ref()?.get("meta")?.get("skill")?.as_str()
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
        text.starts_with("Loaded skill: ")
            || text.starts_with("Loaded built-in skill: ")
            || (legacy && !message.message.is_error && js_trim(&text).starts_with("<skill>"))
    }
}

pub(super) struct SkillState {
    current: HashMap<String, Option<CurrentSkill>>,
    /// Every skill loaded so far, by its latest load.
    loaded: Vec<String>,
}

impl SkillState {
    pub(super) async fn read(live: &[AgentMessage], resolver: Option<&dyn CurrentSkills>, preview: bool) -> Result<Self, String> {
        let mut loaded: Vec<String> = Vec::new();
        let mut load = |name: &str| {
            loaded.retain(|existing| existing != name);
            loaded.push(name.to_owned());
        };
        let mut calls = HashMap::new();
        for message in live {
            if let Some(name) = reload_name(message) {
                load(name);
            }
            calls.extend(message.tool_calls().iter().filter(|call| is_loader(call)).map(|call| (call.id.as_str(), call)));
            if let Some(call) = message.tool_call_id().and_then(|id| calls.get(id))
                && successful_load(message, call.name == "skill_view")
            {
                let name = skill_name(call);
                if !name.is_empty() {
                    load(&name);
                }
            }
            for body in latest_skill_bodies(std::slice::from_ref(message)) {
                load(&body.name);
            }
        }
        let mut current = HashMap::new();
        if let Some(resolver) = resolver {
            for name in &loaded {
                current.insert(name.clone(), resolver.resolve(name, preview).await?);
            }
        }
        Ok(Self { current, loaded })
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
        let calls: HashMap<String, (String, bool)> = tail
            .iter()
            .flat_map(|m| m.tool_calls())
            .filter(|call| is_loader(call))
            .map(|call| (call.id.clone(), (skill_name(call), call.name == "skill_view")))
            .collect();
        let mut definitions = NativeDefinitions::default();
        for message in tail.iter_mut() {
            if let Some((name, legacy)) = message.tool_call_id().and_then(|id| calls.get(id))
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
                    Some(Some(current)) => {
                        // Older viewers could return the instructions inline rather than a separate body.
                        let inline = *legacy && message.message.native_tool_search.is_none() && js_trim(&message.text()).starts_with("<skill>");
                        if let Some(result) = &current.result
                            && !inline
                        {
                            set_result(message, result.summary.clone(), result.native.clone());
                        }
                    }
                    None => {}
                }
            }
            message.message.native_tool_search = message.message.native_tool_search.take().and_then(|payload| definitions.take_new(payload));
        }
    }

    /// One line for each skill loaded so far whose body `tail` does not hold. A line stays for as long as the skill does: work
    /// it covers would otherwise go on without its rules.
    pub(super) fn reload_lines(&self, tail: &[AgentMessage]) -> Vec<AgentMessage> {
        let held: HashSet<String> = latest_skill_bodies(tail).into_iter().map(|body| body.name).collect();
        self.loaded.iter().filter(|name| !held.contains(*name) && !matches!(self.current.get(*name), Some(None))).map(|name| reload_line(name)).collect()
    }
}
