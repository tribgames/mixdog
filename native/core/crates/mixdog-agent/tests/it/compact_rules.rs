//! Rules of the compaction helpers, each stated on a small transcript written in the test: what the meter
//! prices, which ids a compaction reports as dropped, the shape every summary must have and how a broken one
//! is repaired, which tool results a later observation replaces, and what is hidden from the summary's input.

use crate::compact_support;

use compact_support::NoBlobs;
use compact_support::NoRedaction;
use compact_support::Rows;
use compact_support::replay_owner;
use mixdog_agent::compact::conversation::conversation_summary_input;
use mixdog_agent::compact::dropped::dropped_summary;
use mixdog_agent::compact::estimate::MediaMeter;
use mixdog_agent::compact::estimate::MessageMeter;
use mixdog_agent::compact::estimate::PartMeter;
use mixdog_agent::compact::execution_tail::TailContext;
use mixdog_agent::compact::fresh::FreshContext;
use mixdog_agent::compact::observation::stale_observations;
use mixdog_agent::compact::observation::supersede_observation;
use mixdog_agent::compact::redact::redact_tool_call_secrets;
use mixdog_agent::compact::summary::COMPACTION_SYSTEM_PROMPT;
use mixdog_agent::compact::summary::HandoffMeta;
use mixdog_agent::compact::summary::build_compaction_prompt;
use mixdog_agent::compact::summary::build_compaction_prompt_with_budget;
use mixdog_agent::compact::summary::enforce_compact_summary_schema;
use mixdog_agent::compact::summary::enforce_compact_summary_update;
use mixdog_agent::compact::summary::fit_complete_compaction_prompt;
use mixdog_agent::compact::summary::fit_generated_handoff_message;
use mixdog_agent::compact::summary::forked_compaction_prompt;
use mixdog_agent::compact::summary_run::SummaryMode;
use mixdog_agent::compact::summary_schema::minimal_schema_summary;
use mixdog_agent::compact::summary_schema::summary_is_schema_valid;
use mixdog_agent::compact::summary_schema::truncate_summary_by_sections;
use mixdog_agent::message::AgentMessage;
use mixdog_agent::message::Source;
use mixdog_agent::message::ToolKind;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::ImageSource;
use mixdog_core_api::domain::provider::ProviderReplay;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_protocol::ProviderId;
use mixdog_protocol::message_class::user_text::UserText;
use serde_json::json;

struct TextOnly;
impl MediaMeter for TextOnly {
    fn part(&self, part: &ContentPart) -> PartMeter {
        panic!("media part in a text-only transcript: {part:?}")
    }
}

fn call(id: &str, name: &str, arguments: serde_json::Value) -> ToolCall {
    ToolCall { id: id.into(), name: name.into(), arguments, native_type: None }
}

fn asks(calls: Vec<ToolCall>) -> AgentMessage {
    AgentMessage::assistant(String::new(), calls)
}

fn with_id(id: &str, mut message: AgentMessage) -> AgentMessage {
    message.message_id = Some(id.to_owned());
    message
}

// ---- the meter -------------------------------------------------------------------------------------------

#[test]
fn a_message_costs_its_text_plus_a_fixed_per_message_overhead() {
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    assert_eq!(meter.message(&AgentMessage::user("")), 4, "an empty message still costs its framing");
    let all = [AgentMessage::user("one"), AgentMessage::assistant("two words here", Vec::new())];
    assert_eq!(meter.messages(&all), meter.message(&all[0]) + meter.message(&all[1]));
}

#[test]
fn a_tool_result_a_tool_call_and_wide_text_all_cost_more_than_plain_text() {
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    // The result is priced with the id it answers.
    let plain = meter.message(&AgentMessage::user("ok"));
    let result = meter.message(&AgentMessage::tool_text("call_0123456789", "ok", ToolKind::Normal));
    assert!(result > plain, "{result} vs {plain}");
    // The assistant's calls are part of what it sent.
    let bare = meter.message(&AgentMessage::assistant("run", Vec::new()));
    let calling = meter.message(&asks(vec![call("c1", "bash", json!({ "command": "cargo test --workspace --all-features" }))]));
    assert!(calling > bare + 8, "{calling} vs {bare}");
    // Hangul and emoji cost more per character than ASCII.
    let ascii = meter.message(&AgentMessage::user("a ".repeat(50)));
    let hangul = meter.message(&AgentMessage::user("한 ".repeat(50)));
    assert!(hangul > ascii, "{hangul} vs {ascii}");
}

#[test]
fn only_the_replay_of_the_sessions_own_provider_is_priced() {
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let items = json!([{ "type": "message", "content": "x ".repeat(300) }]);
    let bare = AgentMessage::assistant("answer", Vec::new());
    let mut foreign = bare.clone();
    foreign.message.push_replay(ProviderReplay { owner: ProviderId::from("another-provider"), items: items.clone() });
    let mut own = bare.clone();
    own.message.push_replay(ProviderReplay { owner: owner.clone(), items });
    assert_eq!(meter.message(&foreign), meter.message(&bare), "another provider's envelope is never replayed");
    assert!(meter.message(&own) > meter.message(&bare) + 100);
}

// ---- what a compaction reports as dropped -----------------------------------------------------------------

fn transcript_for_dropping() -> Vec<AgentMessage> {
    vec![
        with_id("u1", AgentMessage::user("first request")),
        with_id("a1", AgentMessage::assistant("checking", vec![call("c1", "read", json!({ "path": "a" })), call("c2", "read", json!({ "path": "b" }))])),
        with_id("t1", AgentMessage::tool_text("c1", "contents a", ToolKind::Normal)),
        with_id("t2", AgentMessage::tool_text("c2", "contents b", ToolKind::Normal)),
        with_id("u2", AgentMessage::user("next request")),
    ]
}

#[test]
fn dropped_ids_are_the_messages_that_left_and_the_calls_that_left_in_transcript_order() {
    let before = transcript_for_dropping();
    // The first request and the results are gone; the assistant stays with its text and only its second call.
    let kept_assistant = with_id("a1", AgentMessage::assistant("checking", vec![before[1].tool_calls()[1].clone()]));
    let after = vec![kept_assistant, before[4].clone()];
    let blobs = NoBlobs;
    let (count, dropped) = dropped_summary(&before, &after, &Rows, &NoRedaction, &mut UserText::new(&blobs));
    let dropped = dropped.expect("the transcript shows what left");
    assert_eq!(count, 3, "u1, t1 and t2 left; a1 only lost a call");
    assert_eq!(dropped.message_ids, ["u1", "t1", "t2"], "a1 kept its text, so its row stays");
    assert_eq!(dropped.call_ids, ["c1", "c2"], "c1 left with its assistant part and result, c2 with its result");
}

#[test]
fn nothing_dropped_reports_no_ids() {
    let before = transcript_for_dropping();
    let blobs = NoBlobs;
    let (count, dropped) = dropped_summary(&before, &before, &Rows, &NoRedaction, &mut UserText::new(&blobs));
    assert_eq!(count, 0);
    assert!(dropped.is_none());
}

#[test]
fn a_message_without_a_stable_id_is_never_reported_dropped() {
    let before = vec![AgentMessage::user("no id"), with_id("u2", AgentMessage::user("kept"))];
    let after = vec![before[1].clone()];
    let blobs = NoBlobs;
    let (count, dropped) = dropped_summary(&before, &after, &Rows, &NoRedaction, &mut UserText::new(&blobs));
    assert_eq!((count, dropped.is_none()), (0, true));
}

// ---- the summary's structure -------------------------------------------------------------------------------

const SECTIONS: [&str; 8] = [
    "## Goal",
    "## Constraints & Preferences",
    "## User Messages",
    "## Progress",
    "## Key Decisions",
    "## Next Steps",
    "## Critical Context",
    "## Relevant Files",
];

fn heading_positions(text: &str) -> Vec<usize> {
    SECTIONS.iter().map(|h| text.find(h).unwrap_or_else(|| panic!("{h} missing in:\n{text}"))).collect()
}

fn in_order(positions: &[usize]) -> bool {
    positions.windows(2).all(|w| w[0] < w[1])
}

#[test]
fn compaction_prompts_and_schema_enforce_all_eight_sections_budget_and_runtime_separation() {
    let forked = forked_compaction_prompt();
    assert!(in_order(&heading_positions(&forked)));
    assert!(forked.starts_with("<compaction-request>") && forked.ends_with("</compaction-request>"));
    for rule in [
        "write \"(none)\" in one only when the history shows nothing for it.",
        "quote the user's own words that grant, limit or withdraw permission for an action",
        "An approval the user was asked for and has not answered is not authorized: record that, and record separately what the recorded outcomes show ran; only an action that did not run goes under Next Steps as \"awaiting the user's approval, not run\".",
        "carry forward every decision still in force from the earlier summary and the history, with who made it and why",
    ] {
        assert!(forked.contains(rule), "{rule}");
    }

    let mut notif = AgentMessage::user("Async shell task s1 finished: tests green");
    notif.source = Some(Source::TaskNotification);
    let head = vec![AgentMessage::user("keep the patch small"), notif];

    let create = build_compaction_prompt_with_budget(&head, None, None, Some(16_384));
    let update = build_compaction_prompt_with_budget(&head, Some("## Goal\n- prior"), None, Some(36_384));
    assert!(in_order(&heading_positions(&create)));
    assert!(in_order(&heading_positions(&update)));
    assert!(!create.contains("<previous-summary>"));
    assert!(update.contains("<previous-summary>\n## Goal\n- prior\n</previous-summary>"));
    assert!(create.contains("16384-token"), "isolated create prompt states its token output budget");
    assert!(update.contains("36384-token"), "isolated update prompt states its token output budget");
    assert!(create.contains("1. user:\nkeep the patch small"));
    assert!(create.contains("2. runtime:\nAsync shell task s1 finished: tests green"));

    // Legacy 7-section summaries without ## User Messages are rejected and repaired from real user turns only.
    let legacy_seven = valid_summary().replace("## User Messages\n- body of ## User Messages\n\n", "");
    assert!(!summary_is_schema_valid(&legacy_seven));
    let repaired = enforce_compact_summary_schema(&legacy_seven, &head, &[]);
    assert!(repaired.repaired);
    assert!(summary_is_schema_valid(&repaired.summary));
    let user_section = &repaired.summary[repaired.summary.find("## User Messages").unwrap()..repaired.summary.find("## Progress").unwrap()];
    assert!(user_section.contains("- keep the patch small"));
    assert!(!user_section.contains("Async shell task s1 finished"));
}

#[test]
fn the_prompt_lists_the_history_in_order_and_carries_the_previous_summary_only_when_there_is_one() {
    let head = vec![AgentMessage::user("fix the parser"), AgentMessage::assistant("on it", Vec::new())];
    let fresh = build_compaction_prompt(&head, None);
    assert!(fresh.starts_with("Create a new anchored summary"));
    assert!(!fresh.contains("<previous-summary>"));
    let at = |needle: &str| fresh.find(needle).unwrap_or_else(|| panic!("{needle} missing"));
    assert!(at("1. user:\nfix the parser") < at("2. assistant:\non it"));
    assert!(at("<conversation-history>") < at("1. user:") && at("2. assistant:") < at("</conversation-history>"));

    let updated = build_compaction_prompt(&head, Some("## Goal\n- old goal"));
    assert!(updated.starts_with("Update the anchored summary below"));
    assert!(updated.contains("<previous-summary>\n## Goal\n- old goal\n</previous-summary>"));

    let empty = build_compaction_prompt(&[], Some("## Goal\n- x"));
    assert!(empty.contains("[No additional older messages before the preserved recent tail.]"));
}

#[test]
fn the_summary_rules_ask_for_checks_run_changes_to_others_work_and_verbatim_quotes_of_the_latest_request_and_step() {
    let isolated = build_compaction_prompt(&[AgentMessage::user("fix the parser")], None);
    let forked = mixdog_agent::compact::summary::forked_compaction_prompt();
    for prompt in [&isolated, &forked] {
        assert!(prompt.contains("record each check that ran") && prompt.contains("exact command and whether it passed or failed"), "{prompt}");
        assert!(prompt.contains("each change made to something the agent did not create itself"), "{prompt}");
        assert!(prompt.contains("quote verbatim from the most recent messages the latest user request"), "{prompt}");
        assert!(prompt.contains("the step the agent was in the middle of"), "{prompt}");
    }
    let oriented = mixdog_agent::compact::summary::build_compaction_prompt_with_budget(&[], None, Some("ship it"), None);
    assert!(!oriented.contains("repeat it verbatim"), "orientation no longer forbids the quote the rules ask for: {oriented}");
}

#[test]
fn a_prompt_is_offered_only_when_it_and_the_system_prompt_fit_the_target() {
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let head = vec![AgentMessage::user("fix the parser")];
    let prompt = build_compaction_prompt(&head, None);
    let mut system = AgentMessage::user(COMPACTION_SYSTEM_PROMPT);
    system.message.role = mixdog_core_api::domain::provider::Role::System;
    let needed = meter.messages(&[system, AgentMessage::user(prompt.clone())]);
    assert_eq!(fit_complete_compaction_prompt(&meter, &head, None, needed), Some(prompt));
    assert_eq!(fit_complete_compaction_prompt(&meter, &head, None, needed - 1), None);
}

fn valid_summary() -> String {
    SECTIONS
        .iter()
        .map(|h| {
            if *h == "## Progress" {
                format!("{h}\n### Done\n- parsed\n\n### In Progress\n- (none)\n\n### Blocked\n- (none)")
            } else {
                format!("{h}\n- body of {h}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[test]
fn a_complete_summary_is_accepted_as_written_and_an_empty_one_is_left_empty() {
    assert!(summary_is_schema_valid(&valid_summary()));
    let padded = format!("\n  {}\n\n", valid_summary());
    let kept = enforce_compact_summary_schema(&padded, &[], &[]);
    assert_eq!((kept.summary.as_str(), kept.repaired), (valid_summary().as_str(), false), "only trimmed");
    let empty = enforce_compact_summary_schema("  \n", &[], &[]);
    assert_eq!((empty.summary.as_str(), empty.repaired), ("", false), "an empty answer is rejected by the caller, not repaired");
}

#[test]
fn a_heading_only_counts_when_unindented_and_a_known_section() {
    assert!(!summary_is_schema_valid(&valid_summary().replace("## Goal", "## Goalkeeper")), "a longer word is not the section");
    assert!(!summary_is_schema_valid(&valid_summary().replace("## Goal", "  ## Goal")), "an indented heading does not start a section");
    assert!(summary_is_schema_valid(&valid_summary().replace("## Goal", "## Goal: extra")), "a known title extended at a boundary is its section");
    let fenced = valid_summary().replace("- body of ## Next Steps", "```\n## Not A Heading\n```");
    assert!(summary_is_schema_valid(&fenced), "a heading inside a code fence is text");
    assert!(summary_is_schema_valid(&minimal_schema_summary()));
}

#[test]
fn a_broken_summary_is_repaired_by_keeping_what_the_model_wrote_and_scaffolding_the_rest() {
    let head = vec![AgentMessage::user("Please fix src/lib.rs and then Cargo.toml"), AgentMessage::assistant("Looking at src/lib.rs again", Vec::new())];
    let tail = vec![AgentMessage::user("now run the tests")];
    let broken = "Stray preamble line\n## Goal\n- ship it\n## Progress\n### Done\n- parsed\n## Next Steps\n- release";
    let fixed = enforce_compact_summary_schema(broken, &head, &tail);
    assert!(fixed.repaired);
    let text = &fixed.summary;
    assert!(summary_is_schema_valid(text), "{text}");
    assert!(in_order(&heading_positions(text)), "{text}");
    // What the model wrote stays where it was written.
    assert!(text.contains("## Goal\n- ship it"));
    assert!(text.contains("### Done\n- parsed"));
    assert!(text.contains("## Next Steps\n- release"));
    // Missing User Messages is filled from real user turns in head; other missing sections are scaffolded.
    assert!(text.contains("## Constraints & Preferences\n- (none)"));
    assert!(text.contains("## User Messages\n- Please fix src/lib.rs and then Cargo.toml"));
    assert!(text.contains("## Key Decisions\n- (none)"));
    let critical = &text[text.find("## Critical Context").unwrap()..text.find("## Relevant Files").unwrap()];
    assert!(critical.contains("- Stray preamble line"), "preamble not in {critical}");
    // Relevant files come from the history, each once, in order of appearance.
    assert!(text.ends_with("## Relevant Files\n- src/lib.rs\n- Cargo.toml"), "{text}");

    // A malformed summary that includes User Messages preserves them during repair.
    let with_user_msgs = "## Goal\n- ship it\n## User Messages\n- Fix it without retries, not like that";
    let repaired_with_msgs = enforce_compact_summary_schema(with_user_msgs, &head, &tail);
    assert!(repaired_with_msgs.repaired);
    assert!(summary_is_schema_valid(&repaired_with_msgs.summary));
    assert!(repaired_with_msgs.summary.contains("## User Messages\n- Fix it without retries, not like that"));
}

#[test]
fn indented_and_unknown_headings_in_user_messages_stay_intact_across_validation_and_repair() {
    let quoted_user_msg =
        "- User wrote:\n  ## Goal\n  - nested goal line\n  ## Random Notes\n  - keep indented\n## Custom Markdown Heading\n- still quoted text";
    let complete = valid_summary().replace("- body of ## User Messages", quoted_user_msg);
    assert!(summary_is_schema_valid(&complete), "quoted indented and unknown headings must not invalidate summary");

    // Missing ## Key Decisions forces repair; ## User Messages must stay intact and not scatter into ## Goal or ## Critical Context.
    let broken = complete.replace("## Key Decisions\n- body of ## Key Decisions\n\n", "");
    let fixed = enforce_compact_summary_schema(&broken, &[], &[]);
    assert!(fixed.repaired);
    assert!(summary_is_schema_valid(&fixed.summary), "{}", fixed.summary);
    let goal_section = &fixed.summary[fixed.summary.find("## Goal").unwrap()..fixed.summary.find("## Constraints & Preferences").unwrap()];
    assert!(!goal_section.contains("nested goal line"), "indented ## Goal must not merge into ## Goal:\n{goal_section}");
    let user_section = &fixed.summary[fixed.summary.find("## User Messages").unwrap()..fixed.summary.find("## Progress").unwrap()];
    assert!(user_section.contains("  ## Goal\n  - nested goal line"), "indented heading stayed inside User Messages:\n{user_section}");
    assert!(user_section.contains("  ## Random Notes\n  - keep indented"), "indented unknown heading stayed inside User Messages:\n{user_section}");
    assert!(
        user_section.contains("## Custom Markdown Heading\n- still quoted text"),
        "unindented unknown heading stayed inside User Messages:\n{user_section}"
    );
}

#[test]
fn repair_backfills_missing_user_messages_from_real_user_turns_and_uses_none_only_when_unavailable() {
    let legacy_seven = valid_summary().replace("## User Messages\n- body of ## User Messages\n\n", "");
    assert!(!summary_is_schema_valid(&legacy_seven));

    // Legacy 7-section summary alone (no real user turns) -> - (none).
    let alone = enforce_compact_summary_schema(&legacy_seven, &[], &[]);
    assert!(alone.repaired);
    assert!(summary_is_schema_valid(&alone.summary));
    assert!(alone.summary.contains("## User Messages\n- (none)"));

    // Only assistant + runtime rows -> still - (none).
    let mut notif = AgentMessage::user("Shell task s1 completed");
    notif.source = Some(Source::TaskNotification);
    let mut sched = AgentMessage::user("Nightly schedule finished");
    sched.source = Some(Source::ScheduleResult);
    let runtime_only = vec![AgentMessage::assistant("done", Vec::new()), notif.clone(), sched.clone(), AgentMessage::user("[Request interrupted by user]")];
    let no_real_user = enforce_compact_summary_schema(&legacy_seven, &runtime_only, &[AgentMessage::user("active tail")]);
    assert!(no_real_user.repaired);
    assert!(no_real_user.summary.contains("## User Messages\n- (none)"), "tail and runtime rows must not fill User Messages:\n{}", no_real_user.summary);

    // Real user turns (including multi-line text with an unindented ## Goal) backfill in order; runtime rows excluded.
    let head = vec![
        AgentMessage::user("First: keep the diff minimal"),
        notif,
        AgentMessage::assistant("ok", Vec::new()),
        sched,
        AgentMessage::user("Not like that:\n## Goal\nDo not change routing"),
    ];
    let filled = enforce_compact_summary_schema(&legacy_seven, &head, &[]);
    assert!(filled.repaired);
    assert!(summary_is_schema_valid(&filled.summary), "{}", filled.summary);
    let user_section = &filled.summary[filled.summary.find("## User Messages").unwrap()..filled.summary.find("## Progress").unwrap()];
    let first_at = user_section.find("- First: keep the diff minimal").expect("first user msg");
    let second_at = user_section.find("- Not like that: ## Goal Do not change routing").expect("second user msg on one line");
    assert!(first_at < second_at);
    assert!(!user_section.contains("Shell task s1"));
    assert!(!user_section.contains("Nightly schedule"));
}

#[test]
fn a_repaired_update_keeps_the_user_messages_its_previous_summary_carried() {
    let previous = valid_summary().replace("- body of ## User Messages", "- Not like that: keep the routing as it is");
    let legacy_seven = valid_summary().replace("## User Messages\n- body of ## User Messages\n\n", "");

    // The slice this answer summarized holds no user turn, and the answer left the section out.
    let slice = vec![AgentMessage::assistant("ran the tests", Vec::new())];
    let updated = enforce_compact_summary_update(&legacy_seven, Some(&previous), &slice, &[]);
    assert!(updated.repaired);
    assert!(summary_is_schema_valid(&updated.summary), "{}", updated.summary);
    assert_eq!(updated.summary.matches("- Not like that: keep the routing as it is").count(), 1, "{}", updated.summary);

    // A user turn of the slice follows what was carried.
    let slice = vec![AgentMessage::user("Also keep the log lines")];
    let updated = enforce_compact_summary_update(&legacy_seven, Some(&previous), &slice, &[]);
    let carried_at = updated.summary.find("- Not like that: keep the routing as it is").expect("carried message");
    let new_at = updated.summary.find("- Also keep the log lines").expect("slice message");
    assert!(carried_at < new_at);
}

#[test]
fn a_user_message_ending_in_a_code_fence_leaves_the_repaired_sections_intact() {
    let legacy_seven = valid_summary().replace("## User Messages\n- body of ## User Messages\n\n", "");
    let head = vec![AgentMessage::user("Run this:\n```\ncargo check\n```")];
    let repaired = enforce_compact_summary_schema(&legacy_seven, &head, &[]);
    assert!(summary_is_schema_valid(&repaired.summary), "{}", repaired.summary);
    let bounded = truncate_summary_by_sections(&repaired.summary, 10_000);
    assert!(bounded.contains("## Progress\n### Done"), "later sections must still parse as sections:\n{bounded}");
    assert!(bounded.contains("cargo check"));
}

#[test]
fn user_messages_that_do_not_fit_are_reported_as_condensed_never_as_none() {
    let summary = valid_summary().replace("- body of ## User Messages", "- first request with a long body\n- second request with a long body");
    let bounded = truncate_summary_by_sections(&summary, 4);
    let user_section = &bounded[bounded.find("## User Messages").unwrap()..bounded.find("## Progress").unwrap()];
    assert!(user_section.contains("- [2 earlier user messages condensed]"), "{user_section}");
    assert!(!user_section.contains("- (none)"), "{user_section}");

    let none = truncate_summary_by_sections(&valid_summary().replace("- body of ## User Messages", "- (none)"), 4);
    assert!(none.contains("## User Messages\n- (none)"), "{none}");
}

#[test]
fn user_messages_size_bound_drops_oldest_first_and_reports_condensed_count() {
    let msgs: Vec<String> = (1..=8).map(|i| format!("- user request #{i}: detailed instruction payload number {i}")).collect();
    let full_user_section = msgs.join("\n");
    let summary = valid_summary().replace("- body of ## User Messages", &full_user_section);

    // Bound large enough for the condensed notice + the 3 newest messages, not all 8.
    let newest_three = msgs[5..].join("\n");
    let budget_chars = "- [5 earlier user messages condensed]\n".len() + newest_three.len();
    let bounded = truncate_summary_by_sections(&summary, budget_chars);
    assert!(summary_is_schema_valid(&bounded), "{bounded}");
    let user_section = &bounded[bounded.find("## User Messages").unwrap()..bounded.find("## Progress").unwrap()];
    assert!(user_section.contains("- [5 earlier user messages condensed]"), "must state condensed count:\n{user_section}");
    assert!(!user_section.contains("user request #1"), "oldest dropped:\n{user_section}");
    assert!(!user_section.contains("user request #5"), "5th oldest dropped:\n{user_section}");
    assert!(user_section.contains(&newest_three), "newest kept whole without middle cut:\n{user_section}");
    assert!(!user_section.contains("chars omitted"), "must never middle-truncate User Messages:\n{user_section}");

    // Also verify end-to-end through fit_generated_handoff_message.
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let history = vec![AgentMessage::user("u1"), AgentMessage::assistant("a1", Vec::new())];
    let meta = HandoffMeta { provider: Some("test"), model: "m" };
    let whole = fit_generated_handoff_message(&meter, &Rows, &history, &summary, 1_000_000, &meta).unwrap();
    let minimal = fit_generated_handoff_message(&meter, &Rows, &history, &minimal_schema_summary(), 1_000_000, &meta).unwrap();
    let tight_budget = (meter.message(&minimal) + meter.message(&whole)) / 2;
    let tight = fit_generated_handoff_message(&meter, &Rows, &history, &summary, tight_budget, &meta).unwrap();
    let tight_text = tight.text();
    let tight_users = &tight_text[tight_text.find("## User Messages").unwrap()..tight_text.find("## Progress").unwrap()];
    assert!(!tight_users.contains("chars omitted"), "fit_generated_handoff_message must not middle-cut User Messages:\n{tight_users}");
    assert!(tight_users.contains("earlier user message"), "must carry condensed notice:\n{tight_users}");
    assert!(tight_users.contains("user request #8"), "newest message preserved:\n{tight_users}");
}

#[tokio::test]
async fn runtime_notifications_and_schedule_results_are_labeled_runtime_in_summary_prompt_and_excluded_from_user_messages() {
    use compact_support::NoAttachments;
    use mixdog_agent::offload::Artifact;
    use mixdog_agent::offload::ArtifactStore;

    struct NoArchive;
    #[async_trait::async_trait]
    impl ArtifactStore for NoArchive {
        async fn persist(&self, _: &str) -> Option<Artifact> {
            None
        }
        async fn preview(&self, _: &str) -> Option<Artifact> {
            None
        }
    }

    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let fresh = FreshContext {
        tail: TailContext { meter: &meter, rows: &Rows, archive: &NoArchive, redactor: &NoRedaction, preview: true },
        attachments: &NoAttachments,
    };

    let mut task_notif = AgentMessage::user("Background build task b1 completed with exit 0");
    task_notif.source = Some(Source::TaskNotification);
    let mut schedule_res = AgentMessage::user("Scheduled digest: 3 PRs merged overnight");
    schedule_res.source = Some(Source::ScheduleResult);
    let interrupted = AgentMessage::user("[Request interrupted by user]");

    let messages = vec![
        AgentMessage::user("Please refactor the retry loop without adding timers"),
        AgentMessage::assistant("Working on it.", Vec::new()),
        task_notif,
        schedule_res,
        interrupted,
        AgentMessage::assistant("Noted those runtime events.", Vec::new()),
        AgentMessage::user("Now run the unit tests"),
    ];

    let input = conversation_summary_input(&fresh, &messages).await.expect("summary input");
    let prompt = build_compaction_prompt(&input.messages, None);
    assert!(prompt.contains("user:\nPlease refactor the retry loop without adding timers"), "real user turn labeled user:\n{prompt}");
    assert!(prompt.contains("runtime:\nBackground build task b1 completed with exit 0"), "task notification labeled runtime:\n{prompt}");
    assert!(prompt.contains("runtime:\nScheduled digest: 3 PRs merged overnight"), "schedule result labeled runtime:\n{prompt}");
    assert!(prompt.contains("runtime:\n[Request interrupted by user]"), "control marker labeled runtime:\n{prompt}");
    assert!(!prompt.contains("user:\nBackground build task"), "task notification must not be labeled user");
    assert!(!prompt.contains("user:\nScheduled digest"), "schedule result must not be labeled user");

    let legacy_seven = valid_summary().replace("## User Messages\n- body of ## User Messages\n\n", "");
    let repaired = enforce_compact_summary_schema(&legacy_seven, &input.messages, &[]);
    let user_section = &repaired.summary[repaired.summary.find("## User Messages").unwrap()..repaired.summary.find("## Progress").unwrap()];
    assert!(user_section.contains("- Please refactor the retry loop without adding timers"));
    assert!(!user_section.contains("Background build task"));
    assert!(!user_section.contains("Scheduled digest"));
    assert!(!user_section.contains("Request interrupted"));
}

#[test]
fn a_missing_goal_is_taken_from_the_latest_request_and_a_summary_with_no_files_says_none() {
    let head = vec![AgentMessage::user("older request")];
    let tail = vec![AgentMessage::user("latest request")];
    let fixed = enforce_compact_summary_schema("## Next Steps\n- x", &head, &tail);
    assert!(fixed.summary.contains("## Goal\n- latest request"), "{}", fixed.summary);
    assert!(fixed.summary.ends_with("## Relevant Files\n- (none)"));
    let from_head = enforce_compact_summary_schema("## Next Steps\n- x", &head, &[]);
    assert!(from_head.summary.contains("## Goal\n- older request"), "the history is the fallback");
}

fn points(section: usize) -> String {
    (0..60).map(|n| format!("- point {n} of section {section}")).collect::<Vec<_>>().join("\n")
}

fn long_summary() -> String {
    SECTIONS
        .iter()
        .enumerate()
        .map(|(s, h)| {
            if *h == "## Progress" {
                format!("{h}\n### Done\n{}\n\n### In Progress\n- (none)\n\n### Blocked\n- (none)", points(s))
            } else {
                format!("{h}\n{}", points(s))
            }
        })
        .collect::<Vec<_>>()
        .join("\n\n")
}

#[test]
fn the_summary_message_names_what_it_replaced_and_shrinks_into_the_room_it_has_without_losing_a_section() {
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let history = vec![AgentMessage::user("q"), AgentMessage::assistant("a", Vec::new())];
    let meta = HandoffMeta { provider: Some("anthropic"), model: "opus" };
    let summary = long_summary();
    let whole = fit_generated_handoff_message(&meter, &Rows, &history, &summary, 1_000_000, &meta).expect("room enough");
    let text = whole.text();
    assert_eq!(whole.source, Some(Source::CompactSummary));
    assert!(text.contains("messages=2 ") && text.contains("roles=user:1, assistant:1"), "{text}");
    assert!(text.contains("generated_handoff=true provider=anthropic model=opus"));
    for s in 0..SECTIONS.len() {
        for n in [0, 59] {
            assert!(
                text.contains(&format!("- point {n} of section {s}\n")) || text.ends_with(&format!("- point {n} of section {s}")),
                "a summary that fits is kept whole: section {s} point {n}"
            );
        }
    }

    let room = meter.message(&whole) / 3;
    let tight = fit_generated_handoff_message(&meter, &Rows, &history, &summary, room, &meta).expect("the headings still fit");
    assert!(meter.message(&tight) <= room, "{} > {room}", meter.message(&tight));
    let body = &tight.text()[tight.text().find("## Goal").unwrap()..];
    assert!(summary_is_schema_valid(body) && in_order(&heading_positions(body)), "no section is dropped to fit:\n{body}");
    assert!(body.len() < summary.len());

    let unknown = fit_generated_handoff_message(&meter, &Rows, &history, &summary, 10, &HandoffMeta { provider: None, model: "" });
    assert!(unknown.is_none(), "not even the headings fit");
    let anonymous = fit_generated_handoff_message(&meter, &Rows, &history, &summary, 1_000_000, &HandoffMeta { provider: None, model: "" }).unwrap();
    assert!(anonymous.text().contains("provider=unknown model=unknown"));
}

// ---- observations a later one replaces --------------------------------------------------------------------

fn stale_indices(messages: &[AgentMessage]) -> Vec<usize> {
    let mut indices: Vec<usize> = stale_observations(messages).keys().copied().collect();
    indices.sort_unstable();
    indices
}

fn browser_read(id: &str, snapshot: &str, body: &str) -> [AgentMessage; 2] {
    [asks(vec![call(id, "browser", json!({}))]), AgentMessage::tool_text(id, format!("{body}\n\nSnapshot: {snapshot}\n- button"), ToolKind::Normal)]
}

fn plain_read(id: &str) -> [AgentMessage; 2] {
    [asks(vec![call(id, "read", json!({ "path": "notes.txt" }))]), AgentMessage::tool_text(id, "text", ToolKind::Normal)]
}

#[test]
fn an_older_snapshot_of_a_page_is_replaced_by_a_newer_one_and_keeps_what_preceded_it() {
    let mut messages = vec![AgentMessage::user("browse")];
    messages.extend(browser_read("b1", "p1-s1", "page intro"));
    messages.extend(browser_read("b2", "p1-s2", "page intro"));
    messages.extend(plain_read("r1"));
    let stale = stale_observations(&messages);
    assert_eq!(stale_indices(&messages), [2], "only the older snapshot of page p1");
    let replaced = supersede_observation(&messages[2], &stale[&2], "ORIGIN");
    assert_eq!(replaced.text(), "page intro\n\n[Snapshot p1-s1 superseded: a newer snapshot of this page follows. ORIGIN]");
    assert_eq!(replaced.tool_call_id(), Some("b1"), "the result still answers its call");
}

#[test]
fn the_latest_tool_group_other_pages_and_failed_results_are_never_replaced() {
    // The newer snapshot is in the latest group: the older is replaced, the newest stays verbatim.
    let mut latest = vec![AgentMessage::user("browse")];
    latest.extend(browser_read("b1", "p1-s1", "intro"));
    latest.extend(browser_read("b2", "p1-s2", "intro"));
    assert_eq!(stale_indices(&latest), [2]);
    // Only one group: nothing newer exists, and it is the group in use.
    assert!(stale_indices(&latest[..3]).is_empty());
    // A different page is a different observation.
    let mut pages = vec![AgentMessage::user("browse")];
    pages.extend(browser_read("b1", "p1-s1", "intro"));
    pages.extend(browser_read("b2", "p2-s1", "intro"));
    pages.extend(plain_read("r1"));
    assert!(stale_indices(&pages).is_empty());
    // A failed read observed nothing.
    let mut failed = vec![AgentMessage::user("browse")];
    failed.extend(browser_read("b1", "p1-s1", "intro"));
    failed[2].tool_kind = Some(ToolKind::Error);
    failed.extend(browser_read("b2", "p1-s2", "intro"));
    failed.extend(plain_read("r1"));
    assert!(stale_indices(&failed).is_empty());
    // A group with a call still unanswered stays whole.
    let mut open = vec![AgentMessage::user("browse")];
    open.extend(browser_read("b1", "p1-s1", "intro"));
    open[1] = asks(vec![call("b1", "browser", json!({})), call("b9", "browser", json!({}))]);
    open.extend(browser_read("b2", "p1-s2", "intro"));
    open.extend(plain_read("r1"));
    assert!(stale_indices(&open).is_empty(), "the group of an unanswered call is in use");
}

fn image_result(id: &str) -> AgentMessage {
    let image = ContentPart::Image(ImageSource::Base64 { data: "AAAA".into(), mime_type: "image/png".into(), width: None, height: None });
    AgentMessage::tool_result(id, Content::Parts(vec![ContentPart::Text("shot".into(), None), image]), ToolKind::Normal)
}

fn image_read(id: &str) -> [AgentMessage; 2] {
    [asks(vec![call(id, "read", json!({ "path": "shots/a.png" }))]), image_result(id)]
}

#[test]
fn an_image_file_read_is_kept_for_the_whole_request_and_replaced_once_a_newer_request_reads_it_again() {
    let mut same_request = vec![AgentMessage::user("look")];
    same_request.extend(image_read("r1"));
    same_request.extend(image_read("r2"));
    same_request.extend(plain_read("r3"));
    assert!(stale_indices(&same_request).is_empty(), "both reads belong to the request in progress");

    let mut later = vec![AgentMessage::user("look")];
    later.extend(image_read("r1"));
    later.push(AgentMessage::user("again"));
    later.extend(image_read("r2"));
    later.extend(plain_read("r3"));
    let stale = stale_observations(&later);
    assert_eq!(stale_indices(&later), [2]);
    let replaced = supersede_observation(&later[2], &stale[&2], "ORIGIN");
    let Content::Parts(parts) = &replaced.message.content else { panic!("parts stay parts") };
    assert_eq!(
        parts,
        &[ContentPart::Text("[Image read of shots/a.png superseded: a newer read of this file follows. Read the file again to view it. ORIGIN]".into(), None)],
        "the pixels are gone, a one-line note says why"
    );
}

fn terminal_read(id: &str, lines: &[&str]) -> [AgentMessage; 2] {
    [
        asks(vec![call(id, "terminal", json!({}))]),
        AgentMessage::tool_text(id, format!("Terminal: session-terminal:t1\n\n{}", lines.join("\n")), ToolKind::Normal),
    ]
}

#[test]
fn a_terminal_read_is_replaced_only_when_a_newer_read_of_the_tab_contains_its_lines() {
    let mut grown = vec![AgentMessage::user("watch")];
    grown.extend(terminal_read("t1", &["line a", "line b"]));
    grown.extend(terminal_read("t2", &["line a", "line b", "line c"]));
    grown.extend(plain_read("r1"));
    let stale = stale_observations(&grown);
    assert_eq!(stale_indices(&grown), [2]);
    let replaced = supersede_observation(&grown[2], &stale[&2], "ORIGIN");
    assert_eq!(replaced.text(), "[Terminal session-terminal:t1 read superseded: a newer read of this tab follows. ORIGIN]");

    let mut cleared = vec![AgentMessage::user("watch")];
    cleared.extend(terminal_read("t1", &["line a", "line b"]));
    cleared.extend(terminal_read("t2", &["other output"]));
    cleared.extend(plain_read("r1"));
    assert!(stale_indices(&cleared).is_empty(), "output the newer read no longer shows is the only copy");
}

// ---- what a kept tool call may still carry ---------------------------------------------------------------

#[test]
fn secrets_in_kept_tool_calls_are_redacted_by_key_and_by_shape_and_nothing_else_changes() {
    let args = json!({
        "command": "curl https://example.test",
        "api_key": "abc123",
        "headers": { "Authorization": "Bearer abc", "Accept": "text/plain" },
        "list": [{ "refresh_token": "r" }],
    });
    let original = asks(vec![call("c1", "bash", args)]);
    let [redacted] = <[AgentMessage; 1]>::try_from(redact_tool_call_secrets(std::slice::from_ref(&original))).unwrap();
    assert_eq!(
        redacted.tool_calls()[0].arguments,
        json!({
            "command": "curl https://example.test",
            "api_key": "[redacted]",
            "headers": { "Authorization": "[redacted]", "Accept": "text/plain" },
            "list": [{ "refresh_token": "[redacted]" }],
        })
    );
    assert_eq!(redacted.tool_calls()[0].id, "c1");

    let harmless = asks(vec![call("c2", "read", json!({ "path": "src/lib.rs", "tokens": 5 }))]);
    let [same] = <[AgentMessage; 1]>::try_from(redact_tool_call_secrets(std::slice::from_ref(&harmless))).unwrap();
    assert_eq!(same, harmless, "a call without secrets is returned untouched");

    let as_text = asks(vec![call("c3", "bash", json!("{\"password\":\"hunter2\",\"cwd\":\"/tmp\"}"))]);
    let [text] = <[AgentMessage; 1]>::try_from(redact_tool_call_secrets(std::slice::from_ref(&as_text))).unwrap();
    assert_eq!(text.tool_calls()[0].arguments, json!("{\"password\":\"[redacted]\",\"cwd\":\"/tmp\"}"), "arguments sent as JSON text keep their shape");

    let code_paths = asks(vec![call("c4", "shell", json!({ "command": "cargo test auth::refresh && git clone ssh://git@github.com/org/repo.git" }))]);
    let [untouched] = <[AgentMessage; 1]>::try_from(redact_tool_call_secrets(std::slice::from_ref(&code_paths))).unwrap();
    assert_eq!(untouched, code_paths, "path separators (::) and user-only ssh URLs are not secrets");

    let mixed = asks(vec![call(
        "c5",
        "shell",
        json!({
            "command": "cargo test auth::refresh api_key==sk-live-abc123def456 token===\"ghp_1234567890abcdef123456\" token=s3cr3t"
        }),
    )]);
    let [mixed_out] = <[AgentMessage; 1]>::try_from(redact_tool_call_secrets(std::slice::from_ref(&mixed))).unwrap();
    assert_eq!(
        mixed_out.tool_calls()[0].arguments,
        json!({
            "command": "cargo test auth::refresh api_key=[redacted] token=[redacted] token=[redacted]"
        }),
        ":: stays intact while ==, ===, and = keep redacting"
    );

    let by_shape = asks(vec![call(
        "c6",
        "shell",
        json!({
            "command": "psql postgres://svc:dbpass123@db.internal:5432/app && echo sk-proj-abcdef1234567890 ghp_abcdefghijklmnopqrstuvwx AKIAIOSFODNN7EXAMPLE Basic dXNlcjpwYXNz Basic authentication",
            "key_body": "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEAsecretline\n-----END RSA PRIVATE KEY-----",
            "truncated_pem": "-----BEGIN RSA PRIVATE KEY-----\nProc-Type: 4,ENCRYPTED\nDEK-Info: AES-128-CBC,0123456789ABCDEF\n\n  MIIEowIBAAKCAQEA_cut_line_1\n  AgMBAAECggEA==\nnext_field: keep_me",
            "json_pem": "{\"pem\":\"-----BEGIN OPENSSH PRIVATE KEY-----\\nb3BlbnNzaC1rZXktdjE_cut\\nQyNTUxOQAAACB\",\"ok\":true}"
        }),
    )]);
    let [shape_out] = <[AgentMessage; 1]>::try_from(redact_tool_call_secrets(std::slice::from_ref(&by_shape))).unwrap();
    assert_eq!(
        shape_out.tool_calls()[0].arguments,
        json!({
            "command": "psql postgres://[redacted]@db.internal:5432/app && echo [redacted] [redacted] [redacted] Basic [redacted] Basic authentication",
            "key_body": "[redacted]",
            "truncated_pem": "[redacted]\nnext_field: keep_me",
            "json_pem": "{\"pem\":\"[redacted]\",\"ok\":true}"
        }),
        "shape-based secrets redact without touching plain English or harmless URLs"
    );

    let ordinary = json!({
        "content": "const BEGIN: &str = \"-----BEGIN PRIVATE KEY-----\";\nfn parse(pem: &str) -> Key { decode(pem) }\nconst END: &str = \"-----END PRIVATE KEY-----\";",
        "note": "Basic src/compact/redact.rs and basic rust-analyzer, Basic HTTP-handling",
        "ids": "sk-learn-compatible-api pk-users-email-unique-idx rk-cluster-node-pool-a",
        "image": "docker://ubuntu:22.04@sha256:0123abcd"
    });
    let kept = asks(vec![call("c7", "write", ordinary.clone())]);
    let [kept_out] = <[AgentMessage; 1]>::try_from(redact_tool_call_secrets(std::slice::from_ref(&kept))).unwrap();
    assert_eq!(
        kept_out.tool_calls()[0].arguments,
        json!({
            "content": "const BEGIN: &str = \"[redacted]\";\nfn parse(pem: &str) -> Key { decode(pem) }\nconst END: &str = \"-----END PRIVATE KEY-----\";",
            "note": ordinary["note"],
            "ids": ordinary["ids"],
            "image": ordinary["image"]
        }),
        "code between two key markers, prose after Basic, kebab-case ids and image digests survive"
    );
}

// ---- which user turns are the person's own instruction ---------------------------------------------------

#[test]
fn only_the_persons_own_text_is_an_instruction_not_summaries_reminders_or_runtime_turns() {
    use mixdog_agent::project::is_actual_user_instruction as instruction;
    assert!(instruction(&AgentMessage::user("please fix the bug")));
    assert!(!instruction(&AgentMessage::user("   ")));
    assert!(!instruction(&AgentMessage::user("<system-reminder>state</system-reminder>")), "a reminder envelope is context");
    assert!(instruction(&AgentMessage::user("<system-reminder>state</system-reminder>\nplease fix the bug")), "text after the envelope is the request");
    for source in [
        Source::TaskNotification,
        Source::CompactSummary,
        Source::Skill,
        Source::GoalContinuation,
        Source::ScheduleResult,
        Source::CompactContext,
        Source::ActiveTurnContinuation,
        Source::StreamCutRecovery,
    ] {
        assert!(!instruction(&AgentMessage::sourced(source, "text a model needs")), "{source:?}");
    }
    assert!(!instruction(&AgentMessage::assistant("I will", Vec::new())));
}

fn visualize_read(id: &str, input: serde_json::Value) -> [AgentMessage; 2] {
    [asks(vec![call(id, "visualize", json!({ "action": "inspect", "input": input }))]), AgentMessage::tool_text(id, "layout of the page", ToolKind::Normal)]
}

#[test]
fn a_visualize_readout_is_replaced_by_a_newer_one_of_the_same_tab_and_viewport_once_a_newer_request_begins() {
    let mut messages = vec![AgentMessage::user("design")];
    messages.extend(visualize_read("v1", json!({ "tab": "t1", "viewport": "mobile" })));
    messages.push(AgentMessage::user("again"));
    messages.extend(visualize_read("v2", json!({ "tab": "t1", "viewport": "mobile" })));
    messages.extend(plain_read("r1"));
    let stale = stale_observations(&messages);
    assert_eq!(stale_indices(&messages), [2]);
    let replaced = supersede_observation(&messages[2], &stale[&2], "ORIGIN");
    assert_eq!(
        replaced.text(),
        "[Visualize inspect of tab t1 superseded: a newer inspect of this tab follows. Run visualize inspect on the tab again to get it. ORIGIN]"
    );

    // Within one request both stay; another viewport or tab is another observation.
    let mut same_request = vec![AgentMessage::user("design")];
    same_request.extend(visualize_read("v1", json!({ "tab": "t1", "viewport": "mobile" })));
    same_request.extend(visualize_read("v2", json!({ "tab": "t1", "viewport": "mobile" })));
    same_request.extend(plain_read("r1"));
    assert!(stale_indices(&same_request).is_empty());
    for other in [json!({ "tab": "t1", "viewport": "desktop" }), json!({ "tab": "t2", "viewport": "mobile" })] {
        let mut messages = vec![AgentMessage::user("design")];
        messages.extend(visualize_read("v1", json!({ "tab": "t1", "viewport": "mobile" })));
        messages.push(AgentMessage::user("again"));
        messages.extend(visualize_read("v2", other));
        messages.extend(plain_read("r1"));
        assert!(stale_indices(&messages).is_empty());
    }
}

fn frame_read(id: &str, window: &str, body: serde_json::Value) -> [AgentMessage; 2] {
    let mut frame = json!({ "ok": true, "action": "click", "window_id": window, "elements": [{ "name": "OK" }] });
    if let (Some(extra), Some(map)) = (body.as_object(), frame.as_object_mut()) {
        map.extend(extra.clone());
    }
    [asks(vec![call(id, "computer", json!({}))]), AgentMessage::tool_text(id, frame.to_string(), ToolKind::Normal)]
}

#[test]
fn an_older_frame_of_a_window_keeps_its_outcome_and_loses_its_elements_to_a_newer_frame() {
    let mut messages = vec![AgentMessage::user("click")];
    messages.extend(frame_read("f1", "w1", json!({})));
    messages.extend(frame_read("f2", "w1", json!({})));
    messages.extend(plain_read("r1"));
    let stale = stale_observations(&messages);
    assert_eq!(stale_indices(&messages), [2]);
    let replaced = supersede_observation(&messages[2], &stale[&2], "ORIGIN");
    assert_eq!(replaced.text(), r#"{"ok":true,"action":"click","window_id":"w1","superseded":"a newer observation of this window follows. ORIGIN"}"#);

    let mut other = vec![AgentMessage::user("click")];
    other.extend(frame_read("f1", "w1", json!({})));
    other.extend(frame_read("f2", "w2", json!({})));
    other.extend(plain_read("r1"));
    assert!(stale_indices(&other).is_empty(), "another window is another observation");
}

#[test]
fn a_frame_nested_under_an_observation_is_reduced_in_place() {
    let nested = |id: &str| {
        let text = json!({ "ok": true, "observation": { "window_id": "w1", "elements": [{ "name": "OK" }], "ocr": "text" } }).to_string();
        [asks(vec![call(id, "computer", json!({}))]), AgentMessage::tool_text(id, text, ToolKind::Normal)]
    };
    let mut messages = vec![AgentMessage::user("look")];
    messages.extend(nested("f1"));
    messages.extend(nested("f2"));
    messages.extend(plain_read("r1"));
    let stale = stale_observations(&messages);
    assert_eq!(stale_indices(&messages), [2]);
    let replaced = supersede_observation(&messages[2], &stale[&2], "ORIGIN");
    assert_eq!(replaced.text(), r#"{"ok":true,"observation":{"window_id":"w1","superseded":"a newer observation of this window follows. ORIGIN"}}"#);
}

// ---- the saved summary mode ---------------------------------------------------------------------------------

#[test]
fn the_saved_summary_mode_is_kept_when_it_names_one_else_the_retired_switch_decides() {
    use mixdog_agent::compact::settings::normalize_compaction;
    let modes = [
        Some(json!("smart")),
        Some(json!("maintainer")),
        Some(json!("self")),
        None,
        Some(json!("unknown")),
        Some(json!("Smart")),
        Some(json!(5)),
        Some(json!(null)),
    ];
    let switches = [None, Some(json!(true)), Some(json!(false)), Some(json!("false")), Some(json!(null))];
    for mode in &modes {
        for switch in &switches {
            let mut saved = serde_json::Map::new();
            if let Some(mode) = mode {
                saved.insert("summaryMode".into(), mode.clone());
            }
            if let Some(switch) = switch {
                saved.insert("useMaintainer".into(), switch.clone());
            }
            let named = mode.as_ref().and_then(|m| m.as_str()).filter(|m| ["smart", "maintainer", "self"].contains(m));
            // A valid mode is itself; anything else follows the retired boolean, where only `false` means the conversation's own model.
            let want = match named {
                Some(named) => named,
                None if switch == &Some(json!(false)) => "self",
                None => "smart",
            };
            let got = normalize_compaction(Some(&serde_json::Value::Object(saved.clone())));
            assert_eq!(got["summaryMode"], want, "{saved:?}");
            assert!(!got.contains_key("useMaintainer"), "the retired switch is not kept: {saved:?}");
            // The loop reads the same mode from the same saved values.
            let loop_mode = SummaryMode::normalize(saved.get("summaryMode").and_then(|m| m.as_str()), saved.get("useMaintainer").and_then(|s| s.as_bool()));
            assert_eq!(
                match loop_mode {
                    SummaryMode::Smart => "smart",
                    SummaryMode::Maintainer => "maintainer",
                    SummaryMode::Session => "self",
                },
                want,
                "{saved:?}"
            );
        }
    }
    assert_eq!(normalize_compaction(None)["summaryMode"], "smart", "nothing saved");
}

// ---- protected reference-files manifest --------------------------------------------------------------------

#[test]
fn reference_files_manifest_states_what_remains_and_reads_only_when_exact_text_is_needed() {
    use mixdog_agent::compact::messages::context_ack_message;
    use mixdog_agent::compact::messages::split_protected_context;
    use mixdog_core_api::domain::provider::Role;

    let mut system = AgentMessage::user("system instructions");
    system.message.role = Role::System;
    let mut ref_files = AgentMessage::user("Reference files:\n\n### docs/spec.md\nSECRET_BODY_SPEC\n\n### src/lib.rs\nSECRET_BODY_LIB\n");
    ref_files.message_id = Some("ref-1".to_owned());
    let split = split_protected_context(&[system, ref_files, context_ack_message(), AgentMessage::user("continue the task")]);

    assert_eq!(split.protected_prefix.len(), 3);
    assert_eq!(split.conversation.len(), 1);
    let manifest = &split.protected_prefix[1];
    assert_eq!(manifest.message_id.as_deref(), Some("ref-1"));
    let text = manifest.text();
    assert!(text.starts_with("<system-reminder>\n# Reference files\n"), "{text}");
    assert!(text.ends_with("\n- docs/spec.md\n- src/lib.rs\n</system-reminder>"), "{text}");
    assert!(!text.contains("SECRET_BODY_SPEC") && !text.contains("SECRET_BODY_LIB"), "file bodies must not be re-injected: {text}");

    let body = text
        .strip_prefix("<system-reminder>\n# Reference files\n")
        .and_then(|s| s.strip_suffix("\n- docs/spec.md\n- src/lib.rs\n</system-reminder>"))
        .expect("manifest layout");
    assert!(body.contains("listed by name only") && body.contains("bodies are not included"), "{body}");
    assert!(body.contains("session instructions and remaining conversation below are still in context"), "{body}");
    assert!(body.contains("only when its exact current text is needed for the next step"), "{body}");
    assert!(!body.contains("Re-read a path"), "must not invite blanket re-reads: {body}");
}

// ---- IO read and search observation superseding -----------------------------------------------------------

#[test]
fn repeated_text_reads_supersede_older_exact_or_partial_reads_without_collapsing_disjoint_ranges() {
    let long_a = "line_a ".repeat(60);
    let long_b = "line_b ".repeat(60);
    let truncated = format!("{}\n[lines 1-50 of 400; offset:51 for more]", "line_t ".repeat(60));

    // Disjoint ranges of the same file are distinct observations and must both stay verbatim.
    let mut disjoint = vec![AgentMessage::user("inspect")];
    disjoint.extend([
        asks(vec![call("r1", "read", json!({ "file_path": "src/app.rs", "offset": 1, "limit": 50 }))]),
        AgentMessage::tool_text("r1", long_a.clone(), ToolKind::Normal),
    ]);
    disjoint.extend([
        asks(vec![call("r2", "read", json!({ "file_path": "src/app.rs", "offset": 100, "limit": 50 }))]),
        AgentMessage::tool_text("r2", long_b.clone(), ToolKind::Normal),
    ]);
    disjoint.extend(plain_read("tail"));
    assert!(stale_indices(&disjoint).is_empty(), "disjoint ranges must not supersede each other");

    // A truncated default read does not count as a complete read and must not supersede an earlier range.
    let mut partial_then_truncated = vec![AgentMessage::user("inspect")];
    partial_then_truncated.extend([
        asks(vec![call("r1", "read", json!({ "file_path": "src/app.rs", "offset": 100, "limit": 50 }))]),
        AgentMessage::tool_text("r1", long_a.clone(), ToolKind::Normal),
    ]);
    partial_then_truncated
        .extend([asks(vec![call("r2", "read", json!({ "file_path": "src/app.rs" }))]), AgentMessage::tool_text("r2", truncated, ToolKind::Normal)]);
    partial_then_truncated.extend(plain_read("tail"));
    assert!(stale_indices(&partial_then_truncated).is_empty(), "truncated read must not supersede a different range");

    // A complete (non-truncated, non-ranged) read supersedes an earlier ranged read of the same file,
    // including across Windows/POSIX slash variants.
    let mut partial_then_complete = vec![AgentMessage::user("inspect")];
    partial_then_complete.extend([
        asks(vec![call("r1", "read", json!({ "file_path": "src\\app.rs", "offset": 10, "limit": 40 }))]),
        AgentMessage::tool_text("r1", long_a.clone(), ToolKind::Normal),
    ]);
    partial_then_complete
        .extend([asks(vec![call("r2", "read", json!({ "file_path": "src/app.rs" }))]), AgentMessage::tool_text("r2", long_b.clone(), ToolKind::Normal)]);
    partial_then_complete.extend(plain_read("tail"));
    let stale = stale_observations(&partial_then_complete);
    assert_eq!(stale_indices(&partial_then_complete), [2]);
    let replaced = supersede_observation(&partial_then_complete[2], &stale[&2], "ORIGIN");
    assert_eq!(replaced.text(), "[File read of src\\app.rs superseded: a newer read of this file follows. ORIGIN]");
}

#[test]
fn repeated_readonly_io_queries_supersede_identical_calls_but_preserve_distinct_pagination_and_short_hits() {
    let body = "# src/lib.rs:10 [lines 9-11]\n".repeat(15);

    let mut messages = vec![AgentMessage::user("search")];
    // Identical grep except toolSummary + slash normalization -> earlier call (idx 2) is superseded.
    messages.extend([
        asks(vec![call("g1", "grep", json!({ "pattern": "foo", "path": "src\\core", "toolSummary": "First" }))]),
        AgentMessage::tool_text("g1", body.clone(), ToolKind::Normal),
    ]);
    messages.extend([
        asks(vec![call("g2", "grep", json!({ "pattern": "foo", "path": "src/core", "toolSummary": "Second" }))]),
        AgentMessage::tool_text("g2", body.clone(), ToolKind::Normal),
    ]);
    // Different pagination offset -> distinct query, must not supersede or be superseded.
    messages.extend([
        asks(vec![call("g3", "grep", json!({ "pattern": "foo", "path": "src/core", "offset": 20 }))]),
        AgentMessage::tool_text("g3", body.clone(), ToolKind::Normal),
    ]);
    // Repeated identical code_graph -> earlier call (idx 8) is superseded.
    messages.extend([
        asks(vec![call("cg1", "code_graph", json!({ "mode": "callers", "symbols": "run" }))]),
        AgentMessage::tool_text("cg1", body.clone(), ToolKind::Normal),
    ]);
    messages.extend([
        asks(vec![call("cg2", "code_graph", json!({ "mode": "callers", "symbols": "run" }))]),
        AgentMessage::tool_text("cg2", body.clone(), ToolKind::Normal),
    ]);
    // Short (<240 chars) repeated list results are left untouched.
    messages.extend([asks(vec![call("l1", "list", json!({ "path": "src" }))]), AgentMessage::tool_text("l1", "a.rs\nb.rs", ToolKind::Normal)]);
    messages.extend([asks(vec![call("l2", "list", json!({ "path": "src" }))]), AgentMessage::tool_text("l2", "a.rs\nb.rs", ToolKind::Normal)]);
    messages.extend(plain_read("tail"));

    let stale = stale_observations(&messages);
    assert_eq!(stale_indices(&messages), [2, 8]);
    let replaced_grep = supersede_observation(&messages[2], &stale[&2], "ORIGIN");
    assert_eq!(replaced_grep.text(), "[Repeated grep result superseded: a newer identical grep call follows. ORIGIN]");
    let replaced_cg = supersede_observation(&messages[8], &stale[&8], "ORIGIN");
    assert_eq!(replaced_cg.text(), "[Repeated code_graph result superseded: a newer identical code_graph call follows. ORIGIN]");
}

#[test]
fn offloaded_preview_and_partial_batch_failures_never_supersede_earlier_complete_reads() {
    let full = "full_file_evidence_line ".repeat(40);
    let offloaded_preview = format!(
        "[Tool output offloaded: read → /tmp/offload.txt (12 KB, 400 lines)]\n\n{}\n[preview truncated; full output preserved at the artifact path above]",
        "preview_line ".repeat(30)
    );
    let partial_batch = format!("read 2 (1 failed)\n\nsrc/a.rs [ok]\n{}\n\nsrc/b.rs [error]\nError: not found", "ok_body ".repeat(40));

    // An offloaded truncated preview must NOT supersede an earlier full read of the same path.
    let mut offloaded = vec![AgentMessage::user("inspect")];
    offloaded.extend([asks(vec![call("r1", "read", json!({ "file_path": "src/big.rs" }))]), AgentMessage::tool_text("r1", full.clone(), ToolKind::Normal)]);
    offloaded
        .extend([asks(vec![call("r2", "read", json!({ "file_path": "src/big.rs" }))]), AgentMessage::tool_text("r2", offloaded_preview, ToolKind::Normal)]);
    offloaded.extend(plain_read("tail"));
    assert!(stale_indices(&offloaded).is_empty(), "offloaded truncated preview must not supersede earlier complete read");

    // A partially failed batch read must NOT supersede an earlier successful batch with identical args.
    let mut batch = vec![AgentMessage::user("inspect")];
    batch.extend([
        asks(vec![call("b1", "read", json!({ "file_path": ["src/a.rs", "src/b.rs"] }))]),
        AgentMessage::tool_text("b1", format!("read 2\n\nsrc/a.rs [ok]\n{full}\n\nsrc/b.rs [ok]\n{full}"), ToolKind::Normal),
    ]);
    batch.extend([
        asks(vec![call("b2", "read", json!({ "file_path": ["src/a.rs", "src/b.rs"] }))]),
        AgentMessage::tool_text("b2", partial_batch, ToolKind::Normal),
    ]);
    batch.extend(plain_read("tail"));
    assert!(stale_indices(&batch).is_empty(), "partially failed batch read must not supersede earlier successful batch");
}
