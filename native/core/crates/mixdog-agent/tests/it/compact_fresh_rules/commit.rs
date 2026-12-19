//! The commit and the display figures.

use super::*;

#[test]
fn a_committed_compaction_records_what_changed_and_what_it_cost_and_an_unchanged_one_does_not_count() {
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let signer = TranscriptSigner { meter: &meter, images: &NoImages, rows: &Rows };
    let session = header(
        json!({ "id": "s1", "provider": "openai", "model": "m", "contextWindow": 100_000, "compaction": { "mainBufferTokens": 30_000, "compactCount": 2 } }),
    );
    let before = conversation();
    let status = status(&session, &before, &meter, &signer);
    let plan = compaction_plan(&status, false, true).unwrap().unwrap();
    let after = vec![before[0].clone(), AgentMessage::user("summary"), before[7].clone()];
    let appended = [AgentMessage::assistant("late reply", Vec::new())];
    let facts = SummaryFacts {
        fresh_context: true,
        handoff_source: Some("rules".into()),
        usage: Some(json!({ "inputTokens": 10, "outputTokens": 5 })),
        ..SummaryFacts::default()
    };
    let before_rows = rows_of(&before);
    let commit = |compacted_rows: &[Value], compacted: &[AgentMessage], appended: &[AgentMessage]| {
        commit_compaction(&CommitInput {
            status: &status,
            plan: &plan,
            auto_mode: false,
            now: 10_000.0,
            started_at: 9_000.0,
            commit_started_at: 9_900.0,
            committed_at: 10_000.0,
            fresh: &facts,
            before_rows: &before_rows,
            compacted_rows,
            compacted,
            appended,
            after_tools: RequestTools::default(),
            archived: Some(Archived { dropped: 5, identities: Some(json!({ "messageIds": ["m1"], "callIds": [] })) }),
        })
    };
    let changed = commit(&rows_of(&after), &after, &appended);
    assert!(changed.changed);
    assert_eq!(changed.result["changed"], true);
    assert_eq!(
        (changed.result["beforeMessages"].as_u64(), changed.result["afterMessages"].as_u64()),
        (Some(8), Some(4)),
        "late messages are kept after the compacted ones and counted"
    );
    assert_eq!(changed.result["droppedMessages"], 5);
    assert_eq!(changed.result["droppedIdentities"]["messageIds"], json!(["m1"]));
    assert_eq!(changed.result["handoffSource"], "rules");
    assert_eq!(changed.result["usage"]["outputTokens"], 5);
    assert_eq!(changed.after.messages, 4);
    assert_eq!(changed.after.message_tokens as u64, meter.messages(&after) + meter.messages(&appended));
    let record = &changed.compaction;
    assert_eq!(record["compactCount"], 3);
    assert_eq!((record["lastChanged"].as_bool(), record["lastChangedAt"].as_u64(), record["lastCompactAt"].as_u64()), (Some(true), Some(10_000), Some(10_000)));
    assert_eq!((record["lastDurationMs"].as_u64(), record["lastCommitMs"].as_u64()), (Some(1_000), Some(100)));
    assert_eq!(record["lastBeforeMessageTokens"], meter.messages(&before));

    // The same transcript back: nothing changed, nothing is counted and the reason is stated.
    let same = commit(&before_rows, &before, &[]);
    assert!(!same.changed);
    assert_eq!((same.result["changed"].as_bool(), same.result["reason"].as_str()), (Some(false), Some("nothing to compact")));
    assert_eq!(same.result["droppedMessages"], 0, "an unchanged transcript archives nothing");
    assert_eq!(same.compaction["compactCount"], 2);
}

#[test]
fn a_failed_compaction_keeps_the_transcript_and_records_why_under_the_stage_of_its_trigger() {
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let signer = TranscriptSigner { meter: &meter, images: &NoImages, rows: &Rows };
    let session = header(json!({ "id": "s1", "provider": "openai", "model": "m", "contextWindow": 100_000 }));
    let messages = conversation();
    let status = status(&session, &messages, &meter, &signer);
    let plan = compaction_plan(&status, false, true).unwrap().unwrap();
    let manual = failed_compaction(&status, &plan, false, 500.0, "summary route unavailable", Some("fresh failed"));
    assert_eq!((manual.result["changed"].as_bool(), manual.result["error"].as_str()), (Some(false), Some("summary route unavailable")));
    assert_eq!(manual.result["afterMessages"], 8, "the transcript is as it was");
    assert_eq!(
        (manual.compaction["lastStage"].as_str(), manual.compaction["lastError"].as_str(), manual.compaction["lastFreshContextError"].as_str()),
        (Some("manual_failed"), Some("summary route unavailable"), Some("fresh failed"))
    );
    let automatic = failed_compaction(&status, &plan, true, 500.0, "x", None);
    assert_eq!(automatic.compaction["lastStage"], "post_turn_failed");
    assert_eq!(automatic.compaction["lastFreshContextError"], Value::Null);
}

#[test]
fn the_summarys_usage_joins_the_sessions_totals_by_the_providers_convention() {
    let session = header(json!({ "totalInputTokens": 100, "totalOutputTokens": 10, "totalCachedReadTokens": 5, "tokensCumulative": 110 }));
    let usage = json!({ "inputTokens": 40, "outputTokens": 6, "cachedTokens": 20, "cacheWriteTokens": 4 });
    let includes = usage_totals(&session, &usage, false);
    assert_eq!(
        (
            includes["totalInputTokens"].as_u64(),
            includes["totalOutputTokens"].as_u64(),
            includes["totalCachedReadTokens"].as_u64(),
            includes["totalCacheWriteTokens"].as_u64()
        ),
        (Some(140), Some(16), Some(25), Some(4))
    );
    assert_eq!(includes["totalUncachedInputTokens"], 16, "40 - 20 read - 4 written");
    assert_eq!(includes["tokensCumulative"], 156);
    let excludes = usage_totals(&session, &usage, true);
    assert_eq!(excludes["totalUncachedInputTokens"], 44, "input beside the cache, plus the writes");
}

#[test]
fn a_call_that_reports_its_prompt_becomes_the_context_and_one_that_does_not_leaves_it_unknown() {
    let mut reading = ContextReading::default();
    let usage = Usage { input_tokens: 2, cache_read_tokens: 405_809, cache_write_tokens: 1_943, output_tokens: 7, ..Usage::default() };
    reading.measure(&usage, true);
    assert_eq!(reading.tokens, Some(407_754));
    assert_eq!(reading.display_before(1), 407_754);
    reading.measure(&Usage::default(), true);
    assert_eq!(reading.display_before(1), 1);
}
