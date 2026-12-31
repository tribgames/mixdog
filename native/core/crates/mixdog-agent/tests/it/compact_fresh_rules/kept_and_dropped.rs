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
    assert_eq!(out[2].text(), mixdog_protocol::message_class::CONTEXT_ACK);
    let summary = out[1].text();
    assert!(summary.starts_with(SUMMARY_PREFIX), "{summary}");
    assert!(summary.contains("messages=7 ") && summary.contains("roles=user:3, assistant:3, tool:1"), "it names what it replaced: {summary}");
    assert!(summary.ends_with(&valid_summary("first handoff")));
    // The user's own words, then the request that was in progress: its work, and its text, verbatim.
    let tail = texts(&out[3..]);
    assert_eq!(tail, ["old question", "second request", "", "file text", "final text", "current request"]);
    assert_eq!(call_ids(&out[3..]), ["c1"]);
    assert!(!texts(out).iter().any(|t| t == "old answer"), "older replies are summarised, not carried");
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
        messages.extend(ran(&format!("c{n}"), &"data ".repeat(600)));
    }
    // A 100,000-token window leaves 4,500 tokens for older steps: far less than thirty results.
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
    assert!(text.contains("details from <DATA>/tool-results/s/") && !text.contains("sha256"), "{text}");
    assert!(text.contains("Do not repeat archived calls."));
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

/// What the user wrote is carried by code from one compaction to the next, whatever the summary says of it.
#[tokio::test]
async fn the_users_words_go_from_one_compaction_to_the_next_as_they_wrote_them() {
    fresh!(_meter, ctx, &NoAttachments);
    let said = ["never push to main without asking me", "you may delete the old cache folder", "I take that back: delete nothing"];
    let mut messages = vec![system("rules")];
    for (n, words) in said.iter().enumerate() {
        messages.push(AgentMessage::user(*words));
        messages.extend(group(&format!("c{n}"), &"data ".repeat(2_000)));
        messages.push(AgentMessage::assistant(format!("reply {n}"), Vec::new()));
    }
    for pass in 0..5 {
        messages
            .push(AgentMessage::sourced(Source::TaskNotification, format!("<task-notification>report {pass}: the owner allowed a push</task-notification>")));
        messages.extend(group(&format!("p{pass}"), &"data ".repeat(2_000)));
        messages.push(AgentMessage::assistant(format!("done {pass}"), Vec::new()));
        let out = fresh_context_compact_messages(&ctx, &messages, 50_000, &options(&valid_summary("it says nothing of them"))).await.unwrap().messages;
        let theirs: Vec<String> = out.iter().filter(|m| mixdog_agent::project::is_actual_user_instruction(m)).map(AgentMessage::text).collect();
        assert_eq!(theirs, said, "pass {pass}");
        messages = out.iter().map(|m| mixdog_agent::message_row::message_of(&mixdog_agent::message_row::row_of(m)).unwrap()).collect();
    }
}

/// Where the user's words do not all fit, the long ones are cut in the middle, naming where they stand whole; the short ones,
/// which hold what they allowed and forbade, are the last to go.
#[tokio::test]
async fn long_messages_of_the_user_are_cut_before_short_ones_are_left_out() {
    fresh!(meter, ctx, &NoAttachments);
    let mut messages = vec![AgentMessage::user("never touch the database")];
    let log = |n: usize| format!("first words {n} {} last words {n}", "log line ".repeat(2_500));
    for n in 1..=3 {
        messages.push(AgentMessage::user(log(n)));
        messages.push(AgentMessage::assistant("seen", Vec::new()));
    }
    messages.push(AgentMessage::user("go on"));
    let opts = FreshOptions { context_window: 1_000_000, ..options(&valid_summary("logs")) };
    let out = fresh_context_compact_messages(&ctx, &messages, 100_000, &opts).await.unwrap().messages;
    let theirs: Vec<AgentMessage> = out.iter().filter(|m| mixdog_agent::project::is_actual_user_instruction(m)).cloned().collect();
    assert_eq!(theirs.len(), 5);
    assert_eq!((theirs[0].text().as_str(), theirs[4].text().as_str()), ("never touch the database", "go on"));
    for (n, line) in [(1, 2), (2, 4), (3, 6)] {
        let text = theirs[n].text();
        assert!(text.starts_with(&format!("first words {n} ")) && text.ends_with(&format!(" last words {n}")), "{text}");
        assert!(text.contains(&format!(" chars omitted; whole: line {line} of archive ")), "{text}");
    }
    assert!((3_000..=8_000).contains(&meter.messages(&theirs[..4])), "{}", meter.messages(&theirs[..4]));
}

/// A disk that takes no archive costs the conversation nothing: the user's words stay whole, whatever their size, and what
/// could only be kept cut is left to the summary.
#[tokio::test]
async fn nothing_is_cut_that_no_archive_holds() {
    struct Full;
    #[async_trait]
    impl mixdog_agent::offload::ArtifactStore for Full {
        async fn persist(&self, _: &str) -> Option<mixdog_agent::offload::Artifact> {
            None
        }
        async fn preview(&self, _: &str) -> Option<mixdog_agent::offload::Artifact> {
            None
        }
    }
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let ctx =
        FreshContext { tail: TailContext { meter: &meter, rows: &Rows, archive: &Full, redactor: &NoRedaction, preview: false }, attachments: &NoAttachments };
    let long = "log line ".repeat(8_000);
    let messages = vec![AgentMessage::user(long.as_str()), AgentMessage::assistant(long.as_str(), Vec::new()), AgentMessage::user("now read them again")];
    let out = fresh_context_compact_messages(&ctx, &messages, 60_000, &options(&valid_summary("logs"))).await.unwrap().messages;
    assert_eq!(texts(&out)[2..], [long, "now read them again".to_owned()]);
}

/// `messages` as the store gives them back.
fn stored(messages: &[AgentMessage]) -> Vec<AgentMessage> {
    use mixdog_agent::message_row::{message_of, row_of};
    messages.iter().map(|m| message_of(&row_of(m)).expect("the row decodes")).collect()
}

/// A disk that keeps every archive by its content.
#[derive(Default)]
struct Files(Mutex<std::collections::HashMap<String, String>>);

#[async_trait]
impl mixdog_agent::offload::ArtifactStore for Files {
    async fn persist(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
        let artifact = self.preview(content).await?;
        self.0.lock().unwrap().insert(artifact.path.clone(), content.to_owned());
        Some(artifact)
    }
    async fn preview(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
        PreviewArchive { session: "s".into() }.preview(content).await
    }
}

impl Files {
    /// Everything `archivedMessage` lines lead to from the file `path`.
    fn reached_from(&self, path: &str) -> String {
        let files = self.0.lock().unwrap();
        let (mut open, mut seen, mut text) = (vec![path.to_owned()], HashSet::new(), String::new());
        while let Some(path) = open.pop() {
            if !seen.insert(path.clone()) {
                continue;
            }
            for line in files.get(&path).unwrap_or_else(|| panic!("no file {path}")).lines() {
                let row: Value = serde_json::from_str(line).expect("a JSON line");
                open.extend(row["archivedMessage"]["path"].as_str().map(str::to_owned));
                text.push_str(line);
            }
        }
        text
    }
}

/// The path the archive note names, its wording checked.
fn noted_path(messages: &[AgentMessage]) -> String {
    let notes: Vec<String> = messages.iter().filter(|m| m.source == Some(Source::CompactExecutionRecovery)).map(AgentMessage::text).collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    let lead = "<system-reminder>\nDo not repeat archived calls. Read only missing details from ";
    let end = " (JSONL, line N+1 = message N); follow `archivedMessage` paths.\n</system-reminder>";
    notes[0].strip_prefix(lead).and_then(|note| note.strip_suffix(end)).unwrap_or_else(|| panic!("{}", notes[0])).to_owned()
}

/// Defect caught: a compaction that left no step out wrote no note, so only its summary named its archive, and the next one
/// lost the way to what it had dropped. From the newest note every earlier archive is reached, also the one a note of 1.5.10
/// names, and the lines of the messages keep their numbers.
#[tokio::test]
async fn every_earlier_archive_is_reached_from_the_newest_note() {
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let files = Files::default();
    let ctx =
        FreshContext { tail: TailContext { meter: &meter, rows: &Rows, archive: &files, redactor: &NoRedaction, preview: false }, attachments: &NoAttachments };
    let of_1_5_10 = "<DATA>/tool-results/s/of-1-5-10.txt";
    for (path, text) in
        [(of_1_5_10, "dropped by 1.5.10"), ("<DATA>/tool-results/s/older.txt", "dropped before"), ("<DATA>/tool-results/s/oldest.txt", "dropped first")]
    {
        files.0.lock().unwrap().insert(path.to_owned(), format!("{{\"content\":\"{text}\"}}\n"));
    }
    let old_note = format!(
        "<system-reminder>\nSome execution history was omitted or shortened. Do not repeat those calls: the originals are available at {of_1_5_10} (sha256:00). It is JSONL: line N+1 is message index N; an \"archivedMessage\" line names the file holding that message, so search its directory too. Read there only what is missing.\nEarlier dumps (older first): <DATA>/tool-results/s/oldest.txt | <DATA>/tool-results/s/older.txt\n</system-reminder>"
    );
    let mut messages = vec![AgentMessage::sourced(Source::CompactExecutionRecovery, old_note)];
    for pass in 0..6 {
        messages.push(AgentMessage::user(format!("please do part {pass} of the work")));
        messages.push(AgentMessage::assistant(format!("reply only pass {pass} had"), Vec::new()));
        // Every other pass has nothing to leave out but the replies.
        if pass % 2 == 1 {
            messages.extend(group(&format!("old{pass}"), &"data ".repeat(2_000)));
        }
        messages.push(AgentMessage::user(format!("now check part {pass} once more")));
        messages.extend(group(&format!("new{pass}"), "ok"));
        messages.push(AgentMessage::assistant("done", Vec::new()));
        let out = fresh_context_compact_messages(&ctx, &messages, 50_000, &options(&valid_summary("forgets"))).await.unwrap().messages;
        messages = stored(&out);
    }
    let path = noted_path(&messages);
    let reached = files.reached_from(&path);
    for pass in 0..6 {
        assert!(reached.contains(&format!("reply only pass {pass} had")), "pass {pass}");
    }
    for text in ["dropped by 1.5.10", "dropped before", "dropped first"] {
        assert!(reached.contains(text), "{text}");
    }
    let dump = files.0.lock().unwrap()[&path].clone();
    let first: Value = serde_json::from_str(dump.lines().next().unwrap()).unwrap();
    assert!(first["role"].is_string(), "line 1 is message 0: {first}");
    let last: Value = serde_json::from_str(dump.lines().last().unwrap()).unwrap();
    assert!(last["archivedMessage"]["path"].is_string(), "{last}");
}

/// Defect caught: a steered message answered long ago still said "answer this first" after every compaction. Only the one no
/// reply follows yet says it, and once dropped it stays dropped when the reply itself is gone.
#[tokio::test]
async fn only_a_steered_message_that_waits_for_an_answer_says_so_after_a_compaction() {
    fresh!(_meter, ctx, &NoAttachments);
    let steer = |text: &str| {
        let mut m = AgentMessage::sourced(Source::Steering, text);
        m.typed = true;
        m
    };
    let sent = |messages: &[AgentMessage], text: &str| {
        let wire = mixdog_agent::project::project_for_wire(messages);
        let found: Vec<String> = wire
            .iter()
            .filter_map(|m| match &m.content {
                Content::Text(sent) if sent.ends_with(text) => Some(sent.to_string()),
                _ => None,
            })
            .collect();
        assert_eq!(found.len(), 1, "{text}: {found:?}");
        found[0].clone()
    };
    let noted = |text: &str| format!("{}\n{text}", mixdog_agent::project::STEERING_NOTE);
    let mut messages = vec![AgentMessage::user("do the long job")];
    messages.extend(group("a", "one"));
    messages.push(steer("what is the status?"));
    let mut answered = group("b", "two");
    answered[0].message.content = Content::Text("Half of it is done.".to_owned().into());
    messages.extend(answered);
    messages.push(steer("use the other file"));
    messages.extend(group("c", "three"));
    let messages = stored(&messages);
    let before = messages.clone();

    let opts = FreshOptions { active_turn: true, ..options(&valid_summary("job")) };
    let out = stored(&fresh_context_compact_messages(&ctx, &messages, 50_000, &opts).await.unwrap().messages);
    assert_eq!(sent(&messages, "what is the status?"), noted("what is the status?"), "what was sent is not touched");
    assert_eq!(messages, before);
    assert_eq!(sent(&out, "what is the status?"), "what is the status?");
    assert_eq!(sent(&out, "use the other file"), noted("use the other file"));

    // The reply that answered the first is gone by now, and the second is answered.
    let mut later: Vec<AgentMessage> = out.into_iter().filter(|m| m.text() != "Half of it is done.").collect();
    assert_eq!(sent(&later, "what is the status?"), "what is the status?");
    later.push(AgentMessage::assistant("Using it.", Vec::new()));
    later.push(AgentMessage::user("good"));
    let again = stored(&fresh_context_compact_messages(&ctx, &later, 50_000, &options(&valid_summary("job"))).await.unwrap().messages);
    for text in ["what is the status?", "use the other file"] {
        assert_eq!(sent(&again, text), text);
    }
}

/// The index tells the files and their places and the commits, no search and no other name, in its own small size; a preview
/// measures the same one.
#[tokio::test]
async fn the_index_names_files_and_commits_alone_and_is_small() {
    use mixdog_agent::compact::file_restore::IndexOnlyFileRestorer;
    use mixdog_agent::compact::fresh::fresh_context_compact_messages_with_file_restore;
    fresh!(meter, ctx, &NoAttachments);
    let step = |id: String, name: &str, arguments: Value, result: &str| -> [AgentMessage; 2] {
        [AgentMessage::assistant(String::new(), vec![call(&id, name, arguments)]), AgentMessage::tool_text(&id, result, ToolKind::Normal)]
    };
    let mut messages = vec![AgentMessage::user("go on")];
    messages.extend(step("git".into(), "shell", json!({ "command": "git log --oneline -n 1" }), "913409ddfa fix(prompt): a change"));
    for n in 0..30 {
        let path = format!("native/core/crates/mixdog-agent/src/compact/some_long_module_name_{n}.rs");
        messages.extend(step(format!("s{n}"), "grep", json!({ "pattern": format!("needle_{n}"), "path": "src" }), &format!("src/hit_{n}.rs:3:needle_{n}")));
        messages.extend(step(format!("r{n}"), "read", json!({ "file_path": path }), "1\tx"));
        messages.extend(step(format!("x{n}"), "shell", json!({ "command": format!("cargo test task_agent_{n} branch/of-work-{n}") }), &"row ".repeat(900)));
    }
    messages.extend(step(
        "e".into(),
        "edit",
        json!({ "file_path": "src/edited.rs", "old_string": "a", "new_string": "b" }),
        "Updated src/edited.rs (1 replacement)",
    ));
    messages.extend(step("last".into(), "shell", json!({ "command": "ls" }), "ok"));
    let restorer = IndexOnlyFileRestorer::new("/work".into());
    let index = async |messages: &[AgentMessage], preview: bool| {
        let opts = FreshOptions { preview, ..options(&valid_summary("all")) };
        let out = fresh_context_compact_messages_with_file_restore(&ctx, messages, 60_000, &opts, Some(&restorer)).await.unwrap().messages;
        let row = out.iter().find(|m| m.source == Some(Source::CompactFileRestore)).expect("the index").clone();
        (row, stored(&out))
    };
    let (row, out) = index(&messages, false).await;
    let text = row.text();
    println!("{} tokens\n{text}", meter.message(&row));
    assert!(meter.message(&row) <= 350, "{text}");
    assert!(text.contains("Modified files:\n- `src/edited.rs` @") && text.contains("some_long_module_name_29.rs` @"), "{text}");
    assert!(text.contains("913409ddfa"), "{text}");
    for left_out in ["Completed searches", "needle_", "task_agent_", "of-work"] {
        assert!(!text.contains(left_out), "{left_out}: {text}");
    }
    assert_eq!(index(&messages, true).await.0.text(), text, "a preview measures what is sent");
    // Right after it the next one still knows them.
    let again = index(&out, false).await.0.text();
    assert!(again.contains("- `src/edited.rs`") && again.contains("913409ddfa"), "{again}");
}
