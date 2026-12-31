//! The compactor.

use super::*;

#[tokio::test]
async fn compaction_restores_missing_skill_schemas_once_across_retained_loads() {
    use mixdog_agent::compact::skills::{CurrentSkill, CurrentSkillResult, CurrentSkills};
    let native = json!({"provider": "openai", "toolReferences": ["read"], "openaiTools": [{"name": "read"}]});
    struct Skills(Value);
    #[async_trait]
    impl CurrentSkills for Skills {
        async fn resolve(&self, _: &str, _: bool) -> Result<Option<CurrentSkill>, String> {
            Ok(Some(CurrentSkill {
                body: "<skill>\n<name>alpha</name>\nInstructions.\n</skill>".to_owned(),
                result: Some(CurrentSkillResult {
                    summary: "Loaded skill: alpha\nRequired tools unavailable: search".to_owned(),
                    native: Some(self.0.clone()),
                }),
            }))
        }
    }
    let mut compactor = compactor(None);
    Arc::get_mut(&mut compactor.parts).unwrap().skills = Some(Arc::new(Skills(native.clone())));
    let mut result = AgentMessage::tool_text("repeat", "Loaded skill: alpha", ToolKind::Normal);
    result.message.native_tool_search = Some(native.clone());
    let mut tool_load = AgentMessage::tool_text("load-tool", "Loaded read", ToolKind::Normal);
    tool_load.message.native_tool_search = Some(native.clone());
    let messages = [
        system("Rules"),
        AgentMessage::user("Continue the task."),
        AgentMessage::assistant("", vec![call("load", "Skill", json!({"name": "alpha"}))]),
        AgentMessage::tool_text("load", "Loaded skill: alpha", ToolKind::Normal),
        AgentMessage::assistant("", vec![call("repeat", "Skill", json!({"name": "alpha"}))]),
        result,
        AgentMessage::sourced(Source::Skill, "<skill>\n<name>alpha</name>\nInstructions.\n</skill>"),
        AgentMessage::assistant("", vec![call("load-tool", "load_tool", json!({"names": ["read"]}))]),
        tool_load,
    ];
    let output = compactor.compact(request(&messages, false)).await.unwrap();
    let updated = output.messages.iter().find(|m| m.tool_call_id() == Some("load")).unwrap();
    assert!(updated.text().contains("Required tools unavailable: search"));
    assert_eq!(updated.message.native_tool_search.as_ref(), Some(&native));
    let repeat = output.messages.iter().find(|m| m.tool_call_id() == Some("repeat")).unwrap();
    assert!(repeat.text().contains("Required tools unavailable: search"));
    assert!(repeat.message.native_tool_search.is_none(), "only the first retained load carries the schema");
    let explicit = output.messages.iter().find(|m| m.tool_call_id() == Some("load-tool")).unwrap();
    assert_eq!(explicit.text(), "Loaded read");
    assert!(explicit.message.native_tool_search.is_none(), "the restored Skill already provides the identical schema");
}

#[tokio::test]
async fn a_required_reduction_that_the_summary_does_not_deliver_leaves_the_conversation_as_it_was() {
    let messages = vec![AgentMessage::user("hi"), AgentMessage::assistant("hello", Vec::new()), AgentMessage::user("thanks")];
    let output = compactor(Some(Writes { text: "what was found out ".repeat(20), delay_ms: 0 })).compact(request(&messages, true)).await.expect("no failure");
    assert!(output.skipped, "the rebuilt conversation is not smaller");
    assert_eq!(output.messages, messages);
    assert_eq!(output.dropped_count, 0);
    assert_eq!(output.usage.map(|u| u.output_tokens), Some(5), "the summary was still paid for");
}
