//! `Skill`: loads a skill's SKILL.md. The result is a short stub; the full body arrives once as
//! an injected user message flagged `skill`, and an unchanged repeat load is body-free.

use std::sync::Arc;

use crate::orch::util::JsStr;

use async_trait::async_trait;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::tool::FollowUpMessage;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolOutput;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ThreadId;
use mixdog_protocol::TurnId;

use super::util::PortError;
use super::util::clean;
use super::util::invalid;
use super::util::spec_from_def;

/// The command name model shells find on their PATH to run a bundled skill script.
pub const SKILL_LAUNCHER_COMMAND: &str = "mixdog-skill-node";

/// What arming a loaded skill's tool dependencies tells the model after the stub (the text of
/// Node's `loadSkillToolDependencies`): "Required tools loaded/available/unavailable: …", or, on a
/// native tool-search provider, the payload that replaces the whole result.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub struct ArmNotice {
    /// The lines after the stub, in order.
    pub lines: Vec<String>,
    /// `{provider, toolReferences, openaiTools}` of the deferred tools the provider loads natively;
    /// the result then is `{"nativeToolSearch": {..this, "summary": stub and lines}}`.
    pub native: Option<serde_json::Value>,
}

impl ArmNotice {
    /// The Skill result: `head` (the stub) and the lines, one per line, or the native payload
    /// carrying that text as its summary.
    pub fn result(&self, head: &str) -> String {
        let summary = std::iter::once(head).chain(self.lines.iter().map(String::as_str)).collect::<Vec<_>>().join("\n");
        let Some(serde_json::Value::Object(native)) = &self.native else { return summary };
        let mut payload = native.clone();
        payload.insert("summary".to_owned(), serde_json::Value::String(summary));
        serde_json::json!({ "nativeToolSearch": payload }).to_string()
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LoadedSkill {
    pub content: String,
    /// The skill's directory, for `<base-dir>` and `${MIXDOG_SKILL_DIR}`.
    pub dir: Option<String>,
    /// `builtin` loads silently; user and plugin skills surface as a card.
    pub source: String,
    /// What arming the skill's tool dependencies adds to the result.
    pub notice: ArmNotice,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum SkillLookup {
    /// The skill is off, out of scope or otherwise refused, with the refusal text.
    Refused(String),
    NotFound,
    Loaded(LoadedSkill),
}

/// The skill catalog. `load` also re-arms the skill's deferred tools for the thread (a repeat
/// load re-arms them as before); `by_user` is the turn of the user's own invocation, which alone loads a skill
/// reserved for it. `body_present` is true when the live transcript still holds exactly this body.
/// A thread or transcript that cannot be read is an error, never "not present".
#[async_trait]
pub trait SkillPort: Send + Sync {
    async fn load(&self, thread: &ThreadId, name: &str, cwd: &AbsPath, by_user: Option<&TurnId>) -> Result<SkillLookup, PortError>;
    async fn body_present(&self, thread: &ThreadId, body: &str) -> Result<bool, PortError>;
}

fn escape_xml(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// The injected message: `<skill>` with name, base dir and the body, variables substituted.
pub fn result_envelope(name: &str, content: &str, dir: Option<&str>) -> String {
    let mut body = content.replace("${MIXDOG_SKILL_NODE}", SKILL_LAUNCHER_COMMAND);
    let mut dir_line = String::new();
    if let Some(dir) = dir.filter(|d| !d.is_empty()) {
        let norm = dir.replace('\\', "/");
        body = body.replace("${MIXDOG_SKILL_DIR}", &norm);
        dir_line = format!("<base-dir>{}</base-dir>\n", escape_xml(&norm));
    }
    format!("<skill>\n<name>{}</name>\n{dir_line}{body}\n</skill>", escape_xml(name))
}

pub fn stub(name: &str, source: &str) -> String {
    let kind = if source == "builtin" { "built-in skill" } else { "skill" };
    format!("Loaded {kind}: {}", name.js_trim())
}

pub struct SkillTool {
    spec: ToolSpec,
    skills: Arc<dyn SkillPort>,
}

impl SkillTool {
    pub fn new(skills: Arc<dyn SkillPort>) -> Self {
        Self { spec: spec_from_def(include_str!("defs/Skill.json"), true, &[]), skills }
    }
}

#[async_trait]
impl Tool for SkillTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let name = clean(args.get("name"));
        if name.is_empty() {
            return Err(invalid("name", "Error: skill name is required"));
        }
        let skill = match self.skills.load(&ctx.thread_id, &name, &ctx.cwd, ctx.options.user_invoked.then_some(&ctx.turn_id)).await? {
            SkillLookup::Refused(text) => return Err(super::util::refused("skill", text)),
            SkillLookup::NotFound => {
                return Err(super::util::not_found(&name, format!("Error: skill \"{name}\" not found")));
            }
            SkillLookup::Loaded(skill) => skill,
        };
        let body = result_envelope(&name, &skill.content, skill.dir.as_deref());
        let already = !ctx.options.outside_context && self.skills.body_present(&ctx.thread_id, &body).await?;
        let head = stub(&name, &skill.source);
        let (text, follow_up) = if already {
            (format!("{head} (already active; instructions unchanged — follow them without calling Skill again)"), Vec::new())
        } else {
            (head, vec![FollowUpMessage { text: body, meta: Some("skill".to_owned()) }])
        };
        let text = skill.notice.result(&text);
        Ok(ToolOutput { parts: vec![ToolPart::Text(text)], follow_up_messages: follow_up, ..ToolOutput::default() })
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::tool::ToolError;

    use super::*;

    #[test]
    fn envelope_substitutes_variables_and_escapes_names() {
        assert_eq!(
            result_envelope("a<b", "run ${MIXDOG_SKILL_NODE} ${MIXDOG_SKILL_DIR}/x.mjs", Some("C:\\s\\k")),
            "<skill>\n<name>a&lt;b</name>\n<base-dir>C:/s/k</base-dir>\nrun mixdog-skill-node C:/s/k/x.mjs\n</skill>"
        );
        assert_eq!(result_envelope("n", "body", None), "<skill>\n<name>n</name>\nbody\n</skill>");
    }

    #[test]
    fn stub_marks_builtin_skills() {
        assert_eq!(stub(" x ", "builtin"), "Loaded built-in skill: x");
        assert_eq!(stub("x", "global"), "Loaded skill: x");
    }

    struct Port {
        notice: ArmNotice,
        loaded: Result<(), PortError>,
        present: Result<bool, PortError>,
    }

    #[async_trait]
    impl SkillPort for Port {
        async fn load(&self, _: &ThreadId, _: &str, _: &AbsPath, _: Option<&TurnId>) -> Result<SkillLookup, PortError> {
            self.loaded.clone()?;
            Ok(SkillLookup::Loaded(LoadedSkill {
                content: "# Deck guide".to_owned(),
                dir: Some("/skills/deck-guide".to_owned()),
                source: "global".to_owned(),
                notice: self.notice.clone(),
            }))
        }
        async fn body_present(&self, _: &ThreadId, _: &str) -> Result<bool, PortError> {
            self.present.clone()
        }
    }

    fn port(notice: ArmNotice, present: Result<bool, PortError>) -> Arc<Port> {
        Arc::new(Port { notice, loaded: Ok(()), present })
    }

    struct NoSkill;

    #[async_trait]
    impl SkillPort for NoSkill {
        async fn load(&self, _: &ThreadId, _: &str, _: &AbsPath, _: Option<&TurnId>) -> Result<SkillLookup, PortError> {
            Ok(SkillLookup::NotFound)
        }
        async fn body_present(&self, _: &ThreadId, _: &str) -> Result<bool, PortError> {
            Ok(false)
        }
    }

    /// Node's `viewSkill` answers a missing name and an unknown skill as `Error: …` text
    /// (`fixtures/tool-failures/golden.json`: the model saw `Error: skill "no-such-skill" not found`).
    #[tokio::test]
    async fn a_missing_name_and_an_unknown_skill_are_answered_as_error_lines() {
        let tool = SkillTool::new(Arc::new(NoSkill));
        let unknown = tool.call(&crate::orch::tests::ctx(), serde_json::json!({"name": "no-such-skill"})).await.expect_err("fails");
        assert_eq!(unknown.message_for_model, "Error: skill \"no-such-skill\" not found");
        let missing = tool.call(&crate::orch::tests::ctx(), serde_json::json!({})).await.expect_err("fails");
        assert_eq!(missing.message_for_model, "Error: skill name is required");
    }

    /// A load or transcript read that failed fails the call with the port error's tool error, the
    /// one every port failure maps to.
    #[tokio::test]
    async fn a_failed_port_fails_the_call() {
        let failure = PortError::Failed { capability: "session".to_owned(), message: "header unreadable".to_owned() };
        let expected = ToolError::from(failure.clone());
        let transcript = SkillTool::new(port(ArmNotice::default(), Err(failure.clone())));
        let error = transcript.call(&crate::orch::tests::ctx(), serde_json::json!({"name": "deck-guide"})).await.expect_err("fails");
        assert_eq!(error.message_for_model, expected.message_for_model);
        let arming = SkillTool::new(Arc::new(Port { notice: ArmNotice::default(), loaded: Err(failure), present: Ok(false) }));
        let error = arming.call(&crate::orch::tests::ctx(), serde_json::json!({"name": "deck-guide"})).await.expect_err("fails");
        assert_eq!(error.message_for_model, expected.message_for_model);
    }

    async fn result_of(notice: ArmNotice, already: bool) -> (Vec<ToolPart>, bool) {
        let tool = SkillTool::new(port(notice, Ok(already)));
        let output = tool.call(&crate::orch::tests::ctx(), serde_json::json!({"name": "deck-guide"})).await.expect("loaded");
        (output.parts, output.follow_up_messages.is_empty())
    }

    /// The Skill result is the stub followed by the notice lines in order; a load of a skill already active says so and
    /// injects no body again.
    #[tokio::test]
    async fn the_result_is_the_stub_then_the_notice_lines() {
        let lines = vec![
            "Required tools unavailable: nope (not available in this session)".to_owned(),
            "No tools were installed or enabled and no permissions were changed.".to_owned(),
        ];
        let (parts, no_body) = result_of(ArmNotice { lines, native: None }, false).await;
        assert_eq!(
            parts,
            vec![ToolPart::Text("Loaded skill: deck-guide\nRequired tools unavailable: nope (not available in this session)\nNo tools were installed or enabled and no permissions were changed.".to_owned())]
        );
        assert!(!no_body, "a first load injects the skill's body");
    }

    /// A caller whose model does not read the session's rows (an agent that runs the turn outside the loop) is given the
    /// instructions whatever the session's rows hold: a skill loaded on another route never reached it.
    #[tokio::test]
    async fn a_caller_outside_the_sessions_context_is_given_the_instructions_the_session_already_holds() {
        let tool = SkillTool::new(port(ArmNotice::default(), Ok(true)));
        let mut ctx = crate::orch::tests::ctx();
        ctx.options.outside_context = true;
        let output = tool.call(&ctx, serde_json::json!({"name": "deck-guide"})).await.expect("loaded");
        assert_eq!(output.parts, vec![ToolPart::Text("Loaded skill: deck-guide".to_owned())]);
        assert_eq!(output.follow_up_messages.len(), 1, "the instructions follow the result");
    }

    #[tokio::test]
    async fn a_native_tool_load_answers_with_the_tool_search_payload_and_the_summary() {
        let native = serde_json::json!({"provider": "openai-oauth", "toolReferences": ["office"], "openaiTools": [{"type": "function", "name": "office"}]});
        let line = "Required tools loaded: office. Their full definitions are available on your next request; use them directly without load_tool.";
        let (parts, no_body) = result_of(ArmNotice { lines: vec![line.to_owned()], native: Some(native) }, false).await;
        let expected = serde_json::json!({"nativeToolSearch": {
            "provider": "openai-oauth", "toolReferences": ["office"], "openaiTools": [{"type": "function", "name": "office"}],
            "summary": format!("Loaded skill: deck-guide\n{line}"),
        }});
        assert_eq!(parts, vec![ToolPart::Text(expected.to_string())]);
        assert!(!no_body);
    }

    #[tokio::test]
    async fn an_unchanged_repeat_load_is_already_active_still_reports_the_tools_and_injects_no_body() {
        let line = "Required tools available directly: read.";
        let (parts, no_body) = result_of(ArmNotice { lines: vec![line.to_owned()], native: None }, true).await;
        assert_eq!(
            parts,
            vec![ToolPart::Text(format!(
                "Loaded skill: deck-guide (already active; instructions unchanged — follow them without calling Skill again)\n{line}"
            ))]
        );
        assert!(no_body);
    }
}
