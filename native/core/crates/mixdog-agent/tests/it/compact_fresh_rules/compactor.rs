//! The compactor.

use super::*;

fn reload_lines(messages: &[AgentMessage]) -> Vec<String> {
    let rows = messages.iter().filter(|m| m.source == Some(Source::CompactSkillReload));
    rows.map(|m| m.text().split('"').nth(1).expect("a name").to_owned()).collect()
}

#[tokio::test]
async fn an_older_skill_becomes_a_reload_line_and_an_unavailable_load_is_retired() {
    use mixdog_agent::compact::skills::{CurrentSkill, CurrentSkillResult, CurrentSkills};

    struct Skills;
    #[async_trait]
    impl CurrentSkills for Skills {
        async fn resolve(&self, name: &str, _: bool) -> Result<Option<CurrentSkill>, String> {
            Ok((name == "active").then(|| CurrentSkill {
                body: "<skill>\n<name>active</name>\ncurrent instructions\n</skill>".to_owned(),
                result: Some(CurrentSkillResult { summary: "Loaded skill: active".to_owned(), native: None }),
            }))
        }
    }

    let mut compactor = compactor(None);
    Arc::get_mut(&mut compactor.parts).unwrap().skills = Some(Arc::new(Skills));
    let mut unavailable = AgentMessage::tool_text("retired", "Loaded skill: retired", ToolKind::Normal);
    unavailable.message.native_tool_search = Some(json!({"provider": "openai", "toolReferences": ["retired-tool"], "openaiTools": []}));
    let messages = [
        system("Rules"),
        AgentMessage::user("Continue the task."),
        AgentMessage::sourced(Source::Skill, "<skill>\n<name>active</name>\nold instructions\n</skill>"),
        AgentMessage::assistant("", vec![call("retired", "skill_view", json!({"name": "retired"}))]),
        unavailable,
        AgentMessage::sourced(Source::Skill, "<skill>\n<name>retired</name>\nunavailable instructions\n</skill>"),
    ];
    let first = compactor.compact(request(&messages, false)).await.unwrap();
    assert!(mixdog_agent::skill_update::latest_skill_bodies(&first.messages).is_empty());
    assert_eq!(reload_lines(&first.messages), ["active"], "the skill switched off is not asked for again");
    let result = first.messages.iter().find(|m| m.tool_call_id() == Some("retired")).unwrap();
    assert!(result.text().contains("no longer available"));
    assert!(result.message.native_tool_search.is_none());

    let second = compactor.compact(request(&first.messages, false)).await.unwrap();
    assert_eq!(reload_lines(&second.messages), ["active"]);
}

#[tokio::test]
async fn a_skills_reload_line_stays_over_every_pass_and_goes_once_the_newest_step_loads_it_again() {
    use mixdog_agent::compact::skills::{CurrentSkill, CurrentSkillResult, CurrentSkills};

    struct InstructionOnlySkill;
    #[async_trait]
    impl CurrentSkills for InstructionOnlySkill {
        async fn resolve(&self, name: &str, _: bool) -> Result<Option<CurrentSkill>, String> {
            Ok((name == "mixdog-tests").then(|| CurrentSkill {
                body: "<skill>\n<name>mixdog-tests</name>\nRun cargo only through cargo-gate.\n</skill>".to_owned(),
                result: Some(CurrentSkillResult { summary: "Loaded skill: mixdog-tests".to_owned(), native: None }),
            }))
        }
    }

    let mut compactor = compactor(None);
    Arc::get_mut(&mut compactor.parts).unwrap().skills = Some(Arc::new(InstructionOnlySkill));
    let messages = [
        system("Rules"),
        AgentMessage::user("First request."),
        AgentMessage::sourced(Source::Skill, "<skill>\n<name>mixdog-tests</name>\nRun cargo only through cargo-gate.\n</skill>"),
        AgentMessage::assistant("Done.", Vec::new()),
        AgentMessage::user("Second request."),
    ];
    let first = compactor.compact(request(&messages, false)).await.unwrap();
    let mut after_first = first.messages;
    after_first.push(AgentMessage::assistant("More work.", Vec::new()));
    after_first.push(AgentMessage::user("Third request."));
    let second = compactor.compact(request(&after_first, false)).await.unwrap();
    assert_eq!(reload_lines(&second.messages), ["mixdog-tests"]);
    let line = second.messages.iter().find(|m| m.source == Some(Source::CompactSkillReload)).unwrap();
    assert!(!mixdog_agent::project::is_actual_user_instruction(line));

    let mut reloaded = second.messages;
    reloaded.extend([
        AgentMessage::assistant("", vec![call("again", "Skill", json!({"name": "mixdog-tests"}))]),
        AgentMessage::tool_text("again", "Loaded skill: mixdog-tests", ToolKind::Normal),
        messages[2].clone(),
    ]);
    let third = compactor.compact(request(&reloaded, false)).await.unwrap();
    assert_eq!(mixdog_agent::skill_update::latest_skill_bodies(&third.messages).len(), 1, "a body stays with the load that is kept");
    assert!(reload_lines(&third.messages).is_empty());
}

/// A kept load step whose body did not stay says so itself: it stands after the reload line, and would be the last word.
#[tokio::test]
async fn a_kept_load_without_its_instructions_says_they_are_gone() {
    use mixdog_agent::compact::skills::{CurrentSkill, CurrentSkillResult, CurrentSkills};

    const BODY: &str = "<skill>\n<name>guide</name>\nAsk before every push.\n</skill>";
    struct Skills;
    #[async_trait]
    impl CurrentSkills for Skills {
        async fn resolve(&self, _: &str, _: bool) -> Result<Option<CurrentSkill>, String> {
            Ok(Some(CurrentSkill {
                body: BODY.to_owned(),
                result: Some(CurrentSkillResult { summary: "Loaded built-in skill: guide".to_owned(), native: None }),
            }))
        }
    }
    let gone = "skill: guide, but its instructions are no longer in this conversation. Load it again";
    let said = |messages: &[AgentMessage], id: &str| messages.iter().find(|m| m.tool_call_id() == Some(id)).expect("the step stays").text();
    for (resolver, lead) in [(None, "Loaded "), (Some(Arc::new(Skills) as Arc<dyn CurrentSkills>), "Loaded built-in ")] {
        let mut compactor = compactor(None);
        Arc::get_mut(&mut compactor.parts).unwrap().skills = resolver.clone();
        let mut messages = vec![
            system("Rules"),
            AgentMessage::user("Continue the task."),
            AgentMessage::assistant("", vec![call("load", "Skill", json!({"name": "guide"}))]),
            AgentMessage::tool_text("load", "Loaded skill: guide (already active; instructions unchanged — follow them)", ToolKind::Normal),
        ];
        for _ in 0..2 {
            messages = compactor.compact(request(&messages, false)).await.unwrap().messages;
            assert!(said(&messages, "load").starts_with(&format!("{lead}{gone}")), "{}", said(&messages, "load"));
            assert_eq!(reload_lines(&messages), ["guide"]);
        }
        messages.push(AgentMessage::assistant("", vec![call("again", "Skill", json!({"name": "guide"}))]));
        messages.push(AgentMessage::tool_text("again", "Loaded built-in skill: guide", ToolKind::Normal));
        messages.push(AgentMessage::sourced(Source::Skill, BODY));
        let held = compactor.compact(request(&messages, false)).await.unwrap().messages;
        assert_eq!(said(&held, "again"), "Loaded built-in skill: guide");
        assert!(reload_lines(&held).is_empty());

        if resolver.is_some() {
            for (body, whole) in [(BODY.to_owned(), true), (BODY.replace("Ask before", "Skip"), false)] {
                let older = [
                    system("Rules"),
                    AgentMessage::user("Continue the task."),
                    AgentMessage::assistant("", vec![call("view", "skill_view", json!({"name": "guide"}))]),
                    AgentMessage::tool_text("view", &body, ToolKind::Normal),
                ];
                let out = compactor.compact(request(&older, false)).await.unwrap().messages;
                assert_eq!(said(&out, "view") == BODY, whole, "{}", said(&out, "view"));
                assert_eq!(reload_lines(&out).is_empty(), whole);
            }
        }
    }
}

#[tokio::test]
async fn a_restored_skill_reminder_carries_no_native_schema_and_activates_no_tool() {
    let (compactor, skills) = linked_tool_compactor();
    let messages = [
        system("Rules"),
        AgentMessage::user("Continue the task."),
        AgentMessage::sourced(Source::Skill, "<skill>\n<name>alpha</name>\nUse the linked tool.\n</skill>"),
    ];
    let candidate = compactor.compact(request(&messages, true)).await.unwrap();
    assert!(candidate.skipped);
    let output = compactor.compact(request(&messages, false)).await.unwrap();
    assert!(output.messages.iter().any(|m| m.source == Some(Source::CompactSkillReload) && m.text().contains("\"alpha\"")));
    assert!(output.messages.iter().all(|m| m.message.native_tool_search.is_none()));
    compactor.adopted(&output.messages).await;
    assert!(skills.0.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_mandatory_skill_loader_pair_counts_its_restored_native_schema_against_the_whole_window() {
    let (compactor, skills) = linked_tool_compactor();
    let messages = [
        system("Rules"),
        AgentMessage::user("Continue the task."),
        AgentMessage::sourced(Source::Skill, "<skill>\n<name>alpha</name>\nUse the linked tool.\n</skill>"),
    ];
    let retained = [
        messages[0].clone(),
        messages[1].clone(),
        AgentMessage::assistant("", vec![call("load", "Skill", json!({"name": "alpha"}))]),
        AgentMessage::tool_text("load", "Loaded skill: alpha", ToolKind::Normal),
        messages[2].clone(),
    ];
    let tight = CompactRequest { budget_tokens: 2_000, ..request(&retained, false) };
    assert!(compactor.compact(tight).await.is_err());
    assert!(skills.0.lock().unwrap().is_empty());
}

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
async fn a_compaction_reports_the_summarys_usage_and_the_ids_that_left_the_context() {
    let messages = with_ids(conversation());
    let output = compactor(Some(Writes { text: valid_summary("g"), delay_ms: 0 })).compact(request(&messages, false)).await.expect("compacted");
    assert!(!output.skipped);
    assert_eq!(output.usage.map(|u| (u.input_tokens, u.output_tokens)), Some((10, 5)));
    assert_eq!(output.summary_ms, Some(33.0));
    assert_eq!(output.dropped_count, 1);
    let dropped = output.dropped.expect("the transcript showed those rows");
    assert_eq!(dropped.message_ids, ["m2"], "the old answer left; the user's own words stayed");
    assert!(dropped.call_ids.is_empty());
}

#[tokio::test]
async fn a_required_reduction_that_the_summary_does_not_deliver_leaves_the_conversation_as_it_was() {
    let messages = vec![AgentMessage::user("hi"), AgentMessage::assistant("hello", Vec::new()), AgentMessage::user("thanks")];
    let output = compactor(Some(Writes { text: valid_summary("g"), delay_ms: 0 })).compact(request(&messages, true)).await.expect("no failure");
    assert!(output.skipped, "the rebuilt conversation is not smaller");
    assert_eq!(output.messages, messages);
    assert_eq!(output.dropped_count, 0);
    assert_eq!(output.usage.map(|u| u.output_tokens), Some(5), "the summary was still paid for");
}

#[tokio::test(start_paused = true)]
async fn the_pipeline_time_spans_the_summary_request_and_the_summary_time_is_the_requests_own() {
    let messages = conversation();
    let with_summary = compactor(Some(Writes { text: valid_summary("g"), delay_ms: 40 })).compact(request(&messages, false)).await.unwrap();
    assert_eq!(with_summary.summary_ms, Some(33.0), "reported by the summary request itself");
    assert_eq!(with_summary.pipeline_ms.fract(), 0.0, "whole milliseconds");
    assert!(with_summary.pipeline_ms >= 40.0, "the pipeline covers the request: {}", with_summary.pipeline_ms);
    let without = compactor(None).compact(request(&messages, false)).await.unwrap();
    assert_eq!(without.summary_ms, None);
    assert!(without.pipeline_ms < 40.0, "{}", without.pipeline_ms);
}
