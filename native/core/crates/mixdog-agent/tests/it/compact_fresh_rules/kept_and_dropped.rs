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
    assert!(text.contains("Do not repeat those calls"));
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

fn text_of<'a>(messages: &'a [AgentMessage], id: &str) -> &'a AgentMessage {
    messages.iter().find(|m| m.tool_call_id() == Some(id)).unwrap_or_else(|| panic!("result {id} is kept"))
}

/// The newest two steps keep their results whole, the ones before are cut to their start and end, and all of it stays in
/// 15,000 tokens as the provider counts them, however large the window.
#[tokio::test]
async fn only_the_newest_two_steps_keep_whole_results_in_one_allowance() {
    fresh!(meter, ctx, &NoAttachments);
    let mut messages = vec![system("rules"), AgentMessage::user("do the long job")];
    for n in 1..=60 {
        messages.extend(group(&format!("c{n}"), &format!("start {n} {} end {n}", "data ".repeat(1_000))));
    }
    let opts = FreshOptions { context_window: 1_000_000, token_calibration: 1.4, ..options(&valid_summary("job")) };
    let out = fresh_context_compact_messages(&ctx, &messages, 100_000, &opts).await.unwrap().messages;
    for (id, whole) in [("c60", true), ("c59", true), ("c58", false), ("c57", false)] {
        let text = text_of(&out, id).text();
        let n = &id[1..];
        assert!(text.starts_with(&format!("start {n} ")) && text.ends_with(&format!(" end {n}")), "{id}: {text}");
        assert_eq!(!text.contains(" chars omitted]"), whole, "{id}: {text}");
    }
    let kept: Vec<AgentMessage> = out.iter().filter(|m| m.role() == Role::Tool || !m.tool_calls().is_empty()).cloned().collect();
    let tokens = meter.messages(&kept) as f64 * 1.4;
    assert!((12_000.0..=15_000.0).contains(&tokens), "the kept steps take {tokens}");
    assert!(out.iter().any(|m| m.source == Some(Source::CompactExecutionRecovery)), "the cut results are archived");
}

/// The messages after a held summary are all there, in the allowance any compaction has: what they take, the steps the
/// summary covers do not get.
#[tokio::test]
async fn an_early_summary_does_not_enlarge_what_is_kept() {
    fresh!(meter, ctx, &NoAttachments);
    let mut messages = vec![system("rules"), AgentMessage::user("do the long job")];
    for n in 1..=60 {
        messages.extend(group(&format!("c{n}"), &"data ".repeat(1_000)));
    }
    let opts = FreshOptions { context_window: 1_000_000, active_turn: true, ..options(&valid_summary("job")) };
    let mut sizes = Vec::new();
    for ends in [messages.len(), messages.len() - 2, messages.len() - 20] {
        let held = FreshOptions { summary_ends: Some(ends), ..opts.clone() };
        let out = fresh_context_compact_messages(&ctx, &messages, 100_000, &held).await.unwrap().messages;
        let kept = call_ids(&out);
        for message in &messages[ends..] {
            assert!(message.tool_calls().iter().all(|call| kept.contains(&call.id)), "{:?} came after the summary", message.tool_calls());
        }
        assert!(pairs_whole(&out));
        let covered = ends - 1;
        assert!(out[1].text().contains(&format!("messages={covered} ")), "the summary stands for what it covers only: {}", out[1].text());
        sizes.push(meter.messages(&out));
    }
    assert!(sizes.iter().all(|size| size.abs_diff(sizes[0]) < 1_000), "{sizes:?}");
}

/// Old arguments are cut inside their fields, so the call still names its file.
#[tokio::test]
async fn an_older_steps_long_argument_is_cut_and_its_path_kept() {
    fresh!(_meter, ctx, &NoAttachments);
    let mut messages = vec![AgentMessage::user("write it")];
    messages.push(AgentMessage::assistant(
        String::new(),
        vec![call("w", "write", json!({ "file_path": "src/new.rs", "content": "line of code\n".repeat(2_000) }))],
    ));
    messages.push(AgentMessage::tool_text("w", "written", ToolKind::Normal));
    messages.extend(group("c1", "one"));
    messages.extend(group("c2", "two"));
    let out = fresh_context_compact_messages(&ctx, &messages, 50_000, &options(&valid_summary("write"))).await.unwrap().messages;
    let kept = out.iter().flat_map(|m| m.tool_calls()).find(|call| call.id == "w").expect("the older call is kept");
    assert_eq!(kept.arguments["file_path"], "src/new.rs");
    let content = kept.arguments["content"].as_str().unwrap();
    assert!(content.starts_with("line of code") && content.contains(" chars omitted]") && content.len() < 2_500, "{content}");
}

/// An instruction kept from far back does not read as unanswered: the reply that ended it is kept, cut where it has no room.
#[tokio::test]
async fn a_kept_instruction_keeps_its_reply_short_where_the_allowance_is_full() {
    fresh!(_meter, ctx, &NoAttachments);
    let mut messages = vec![AgentMessage::user("first request")];
    messages.extend(group("c0", "zero"));
    messages.push(AgentMessage::assistant(format!("first answer {} done", "words ".repeat(1_000)), Vec::new()));
    messages.push(AgentMessage::user("second request"));
    for n in 1..=12 {
        messages.extend(group(&format!("c{n}"), &"data ".repeat(600)));
    }
    let out = fresh_context_compact_messages(&ctx, &messages, 50_000, &options(&valid_summary("two"))).await.unwrap().messages;
    let texts = texts(&out);
    let first = texts.iter().position(|t| t == "first request").expect("the user's words stay");
    assert!(texts[first + 1].starts_with("first answer ") && texts[first + 1].ends_with(" done"), "{texts:#?}");
    assert!(texts[first + 1].contains(" chars omitted]") && texts[first + 1].len() < 700, "{}", texts[first + 1]);
    assert!(texts.iter().any(|t| t == "second request"));
}

/// What a cut or left out step worked on stays by name, and a later compaction still lists it.
#[tokio::test]
async fn the_names_a_compaction_drops_are_listed_and_carried_on() {
    use mixdog_agent::compact::file_restore::IndexOnlyFileRestorer;
    use mixdog_agent::compact::fresh::fresh_context_compact_messages_with_file_restore as compact;
    fresh!(meter, ctx, &NoAttachments);
    let restorer = IndexOnlyFileRestorer::new("/work".into());
    let mut messages = vec![AgentMessage::user("release it")];
    messages.push(AgentMessage::assistant(
        "long text ".repeat(4_000),
        vec![call("t", "shell", json!({ "command": "git push origin release/next-one && gh run view --log task_9f2k of 87ab6842fe" }))],
    ));
    messages.push(AgentMessage::tool_text("t", "ok", ToolKind::Normal));
    messages.extend(group("c1", "one"));
    let opts = options(&valid_summary("release"));
    let first = compact(&ctx, &messages, 50_000, &opts, Some(&restorer)).await.unwrap().messages;
    let index = |messages: &[AgentMessage]| messages.iter().find(|m| m.source == Some(Source::CompactFileRestore)).expect("the index").text();
    assert!(call_ids(&first).iter().all(|id| id != "t"), "the step is left out");
    let listed = index(&first);
    assert!(["release/next-one", "task_9f2k", "87ab6842fe"].iter().all(|name| listed.contains(name)), "{listed}");
    assert!(meter.message(&AgentMessage::user(listed.clone())) < 2_000);
    let stored: Vec<AgentMessage> = first.iter().map(|m| mixdog_agent::message_row::message_of(&mixdog_agent::message_row::row_of(m)).unwrap()).collect();
    let second = compact(&ctx, &stored, 50_000, &opts, Some(&restorer)).await.unwrap().messages;
    assert!(index(&second).contains("release/next-one"), "{}", index(&second));
}
