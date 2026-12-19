//! What a rebuild keeps, summarises and drops.

use super::*;

#[tokio::test]
async fn a_rebuild_with_a_handoff_keeps_the_rules_then_the_summary_then_the_current_request_with_its_work() {
    fresh!(meter, ctx, &NoAttachments);
    let messages = conversation();
    let result = fresh_context_compact_messages(&ctx, &messages, 50_000, &options(&valid_summary("first handoff"))).await.expect("fits");
    assert!(result.fresh_context);
    let out = &result.messages;
    assert_eq!(texts(out)[0], "system rules", "the protected prefix leads");
    assert_eq!(out[1].source, Some(Source::CompactSummary));
    assert_eq!(out[2].source, Some(Source::ContextAck), "a stable acknowledgement closes the injected context turn");
    assert_eq!(out[2].text(), ".");
    let summary = out[1].text();
    assert!(summary.starts_with(SUMMARY_PREFIX), "{summary}");
    assert!(summary.contains("messages=7 ") && summary.contains("roles=user:3, assistant:3, tool:1"), "it names what it replaced: {summary}");
    assert!(summary.ends_with(&valid_summary("first handoff")));
    // The conversation resumes at the request that was in progress: its work, and its text, verbatim.
    let tail = texts(&out[3..]);
    assert_eq!(tail, ["second request", "", "file text", "final text", "current request"]);
    assert_eq!(call_ids(&out[3..]), ["c1"]);
    assert!(!texts(out).iter().any(|t| t == "old question" || t == "old answer"), "older requests are summarised, not carried");
    assert!(pairs_whole(out));
    assert_eq!(meter.messages(&out[..1]), meter.messages(&messages[..1]), "the rules are carried unchanged");
}

#[tokio::test]
async fn a_rebuild_without_a_handoff_keeps_the_previous_summary_and_only_one_summary_ever_exists() {
    fresh!(_meter, ctx, &NoAttachments);
    let first = fresh_context_compact_messages(&ctx, &conversation(), 50_000, &options(&valid_summary("first handoff"))).await.unwrap().messages;
    let mut later = first.clone();
    later.push(AgentMessage::assistant("more text", Vec::new()));
    later.push(AgentMessage::user("third request"));
    // Rule-only: the earlier summary is carried.
    let carried = fresh_context_compact_messages(&ctx, &later, 50_000, &options("")).await.unwrap().messages;
    let summaries = |messages: &[AgentMessage]| messages.iter().filter(|m| m.source == Some(Source::CompactSummary)).count();
    assert_eq!(summaries(&carried), 1);
    assert!(carried.iter().any(|m| m.text().contains("first handoff")));
    // A new handoff replaces it.
    let replaced = fresh_context_compact_messages(&ctx, &later, 50_000, &options(&valid_summary("second handoff"))).await.unwrap().messages;
    assert_eq!(summaries(&replaced), 1);
    assert!(replaced.iter().any(|m| m.text().contains("second handoff")));
    assert!(!replaced.iter().any(|m| m.text().contains("first handoff")), "stale details are not carried");
    assert_eq!(replaced.last().map(AgentMessage::text).as_deref(), Some("third request"));
}

#[tokio::test]
async fn a_transcript_that_already_fits_is_left_alone_unless_the_pass_is_forced() {
    fresh!(_meter, ctx, &NoAttachments);
    let messages = conversation();
    let not_forced = FreshOptions { force: false, ..options("") };
    let same = fresh_context_compact_messages(&ctx, &messages, 50_000, &not_forced).await.unwrap();
    assert!(!same.fresh_context);
    assert_eq!(same.messages, messages);
    let forced = fresh_context_compact_messages(&ctx, &messages, 50_000, &options("")).await.unwrap();
    assert!(forced.fresh_context);
}

#[tokio::test]
async fn older_tool_work_is_cut_as_whole_groups_newest_kept_and_the_cut_is_named_in_a_recovery_note() {
    fresh!(_meter, ctx, &NoAttachments);
    let mut messages = vec![system("rules"), AgentMessage::user("do the long job")];
    for n in 1..=30 {
        messages.extend(group(&format!("c{n}"), &"data ".repeat(600)));
    }
    // A 100,000-token window leaves 5,000 tokens for tool history: far less than thirty results.
    let result = fresh_context_compact_messages(&ctx, &messages, 50_000, &options(&valid_summary("job"))).await.unwrap();
    let out = &result.messages;
    let kept = call_ids(out);
    assert!(!kept.is_empty() && kept.len() < 30, "{kept:?}");
    assert_eq!(kept.last().map(String::as_str), Some("c30"), "the newest group is always kept");
    let first: usize = kept[0][1..].parse().unwrap();
    let expected: Vec<String> = (first..=30).map(|n| format!("c{n}")).collect();
    assert_eq!(kept, expected, "the cut falls once, at the oldest end");
    assert!(pairs_whole(out), "a call and its result are kept or cut together");
    let newest = out.iter().find(|m| m.tool_call_id() == Some("c30")).unwrap();
    assert_eq!(newest.text(), "data ".repeat(600), "the newest result is verbatim");
    let note = out.iter().find(|m| m.source == Some(Source::CompactExecutionRecovery)).expect("a recovery note");
    let text = note.text();
    assert!(text.contains("available at <DATA>/tool-results/s/") && text.contains("(sha256:"), "{text}");
    assert!(text.contains("not an instruction to repeat those calls"));
    assert!(out.iter().any(|m| m.text() == "do the long job"), "the request those calls served stays");
}

#[tokio::test]
async fn tool_arguments_that_look_like_secrets_are_redacted_in_what_is_kept() {
    fresh!(_meter, ctx, &NoAttachments);
    let mut messages = vec![AgentMessage::user("log in")];
    messages.push(AgentMessage::assistant(String::new(), vec![call("c1", "browser", json!({ "password": "hunter2", "url": "https://example.test" }))]));
    messages.push(AgentMessage::tool_text("c1", "ok", ToolKind::Normal));
    let result = fresh_context_compact_messages(&ctx, &messages, 50_000, &options(&valid_summary("login"))).await.unwrap();
    let kept = result.messages.iter().flat_map(|m| m.tool_calls()).next().expect("the call is kept");
    assert_eq!(kept.arguments, json!({ "password": "[redacted]", "url": "https://example.test" }));
}

#[tokio::test]
async fn a_call_without_a_result_gets_a_stub_result_and_a_result_without_a_call_is_dropped() {
    fresh!(_meter, ctx, &NoAttachments);
    let mut messages = vec![system("rules"), AgentMessage::user("go")];
    messages.push(AgentMessage::assistant(String::new(), vec![call("lost", "read", json!({}))]));
    messages.extend(group("c2", "two"));
    messages.push(AgentMessage::tool_text("orphan", "result of nothing", ToolKind::Normal));
    messages.push(AgentMessage::user("and now"));
    let result = fresh_context_compact_messages(&ctx, &messages, 50_000, &options(&valid_summary("go"))).await.unwrap();
    assert!(pairs_whole(&result.messages), "{:?}", texts(&result.messages));
    let stub = result.messages.iter().find(|m| m.tool_call_id() == Some("lost")).expect("the call stays paired");
    assert_eq!(stub.text(), MISSING_TOOL_RESULT);
    assert!(!result_ids(&result.messages).contains(&"orphan".to_owned()));
}

#[tokio::test]
async fn a_latest_message_too_large_for_the_model_fails_with_the_size_it_needs() {
    fresh!(_meter, ctx, &NoAttachments);
    let messages = vec![system("rules"), AgentMessage::user("word ".repeat(40_000))];
    let Err(FreshError::LatestTurnExceeds(text)) = fresh_context_compact_messages(&ctx, &messages, 10_000, &options("")).await else { panic!("not refused") };
    assert!(text.contains(LATEST_TURN_EXCEEDS_CONTEXT), "{text}");
    assert!(text.contains("100,000-token window"), "{text}");
    assert!(text.contains("The latest message and protected session context"), "no attachments to blame: {text}");
}

#[tokio::test]
async fn a_handoff_too_large_for_the_budget_fails_instead_of_dropping_older_context() {
    fresh!(_meter, ctx, &NoAttachments);
    let huge = format!("{}\n{}", valid_summary("big"), "- detail ".repeat(20_000));
    let Err(error) = fresh_context_compact_messages(&ctx, &conversation(), 20_000, &options(&huge)).await else { panic!("accepted") };
    assert!(matches!(error, FreshError::Failed(_)));
    assert!(
        error.message().contains("complete handoff exceeds the compact budget") && error.message().contains("refusing to drop older context"),
        "{}",
        error.message()
    );
}

#[tokio::test]
async fn a_pass_with_no_budget_is_refused() {
    fresh!(_meter, ctx, &NoAttachments);
    let Err(error) = fresh_context_compact_messages(&ctx, &conversation(), 0, &options("")).await else { panic!("accepted") };
    assert!(error.message().contains("budgetTokens must be > 0"));
}
