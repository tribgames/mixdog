//! The rebuilt conversation after a compaction (what is kept, summarised and dropped, and where the cut
//! falls), the handoff summary run, the pressure state across a compaction, the commit record and images,
//! each stated on a small transcript written in the test.

use crate::compact_status_rules::NoImages;
use crate::compact_status_rules::TextOnly;
use crate::compact_support;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use compact_support::NoAttachments;
use compact_support::NoBlobs;
use compact_support::NoRedaction;
use compact_support::NoVars;
use compact_support::PreviewArchive;
use compact_support::Rows;
use compact_support::replay_owner;
use mixdog_agent::boundary::ContextReading;
use mixdog_agent::compact::compactor::CompactorConfig;
use mixdog_agent::compact::compactor::FreshCompactor;
use mixdog_agent::compact::compactor::FreshParts;
use mixdog_agent::compact::compactor::Handoff;
use mixdog_agent::compact::compactor::HandoffSource;
use mixdog_agent::compact::estimate::MessageMeter;
use mixdog_agent::compact::execution_tail::TailContext;
use mixdog_agent::compact::fresh::AttachmentSeam;
use mixdog_agent::compact::fresh::FreshContext;
use mixdog_agent::compact::fresh::FreshError;
use mixdog_agent::compact::fresh::FreshOptions;
use mixdog_agent::compact::fresh::LATEST_TURN_EXCEEDS_CONTEXT;
use mixdog_agent::compact::fresh::SUMMARY_PREFIX;
use mixdog_agent::compact::fresh::fresh_context_compact_messages;
use mixdog_agent::compact::image::CodecError;
use mixdog_agent::compact::image::Encoded;
use mixdog_agent::compact::image::ImageCodec;
use mixdog_agent::compact::image::ImageSize;
use mixdog_agent::compact::image::ToolImageCompactor;
use mixdog_agent::compact::image::superseding_metadata_text;
use mixdog_agent::compact::image::target_dimensions;
use mixdog_agent::compact::pressure::Archived;
use mixdog_agent::compact::pressure::Books;
use mixdog_agent::compact::pressure::CommitInput;
use mixdog_agent::compact::pressure::Header;
use mixdog_agent::compact::pressure::Route;
use mixdog_agent::compact::pressure::StatusInput;
use mixdog_agent::compact::pressure::SummaryFacts;
use mixdog_agent::compact::pressure::TranscriptSigner;
use mixdog_agent::compact::pressure::commit_compaction;
use mixdog_agent::compact::pressure::compaction_plan;
use mixdog_agent::compact::pressure::failed_compaction;
use mixdog_agent::compact::pressure::restore_turn_checkpoint_context_state;
use mixdog_agent::compact::pressure::send_pressure;
use mixdog_agent::compact::pressure::usage_change;
use mixdog_agent::compact::pressure::usage_totals;
use mixdog_agent::compact::summary::COMPACTION_SYSTEM_PROMPT;
use mixdog_agent::compact::summary::build_compaction_prompt;
use mixdog_agent::compact::summary_run;
use mixdog_agent::compact::summary_run::HandoffInput;
use mixdog_agent::compact::summary_run::SummaryCall;
use mixdog_agent::compact::summary_run::SummaryFailure;
use mixdog_agent::compact::summary_run::SummaryResponse;
use mixdog_agent::compact::summary_run::SummarySender;
use mixdog_agent::compact::summary_run::generate_fresh_handoff_summary;
use mixdog_agent::compact::summary_schema::summary_is_schema_valid;
use mixdog_agent::compact::tool_schema::RequestTools;
use mixdog_agent::env::CompactError;
use mixdog_agent::env::CompactRequest;
use mixdog_agent::env::CompactTrigger;
use mixdog_agent::env::Compactor;
use mixdog_agent::message::AgentMessage;
use mixdog_agent::message::Source;
use mixdog_agent::message::ToolKind;
use mixdog_agent::offload::ImageCompactor;
use mixdog_agent::offload::ImageOutcome;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::MISSING_TOOL_RESULT;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::StopReason;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_core_api::domain::provider::Usage;
use serde_json::Value;
use serde_json::json;

macro_rules! fresh {
    ($meter:ident, $ctx:ident, $attachments:expr) => {
        let owner = replay_owner();
        let $meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
        let archive = PreviewArchive { session: "s".into() };
        let $ctx = FreshContext {
            tail: TailContext { meter: &$meter, rows: &Rows, archive: &archive, redactor: &NoRedaction, preview: true },
            attachments: $attachments,
        };
    };
}

fn system(text: &str) -> AgentMessage {
    let mut m = AgentMessage::user(text);
    m.message.role = Role::System;
    m
}

fn call(id: &str, name: &str, arguments: Value) -> ToolCall {
    ToolCall { id: id.into(), name: name.into(), arguments, native_type: None }
}

fn group(id: &str, result: &str) -> [AgentMessage; 2] {
    [
        AgentMessage::assistant(String::new(), vec![call(id, "read", json!({ "path": format!("{id}.txt") }))]),
        AgentMessage::tool_text(id, result, ToolKind::Normal),
    ]
}

fn options(handoff: &str) -> FreshOptions {
    FreshOptions { force: true, context_window: 100_000, handoff_text: handoff.to_owned(), ..FreshOptions::default() }
}

fn call_ids(messages: &[AgentMessage]) -> Vec<String> {
    messages.iter().flat_map(|m| m.tool_calls().iter().map(|c| c.id.clone())).collect()
}

fn result_ids(messages: &[AgentMessage]) -> Vec<String> {
    messages.iter().filter(|m| m.role() == Role::Tool).filter_map(|m| m.tool_call_id().map(str::to_owned)).collect()
}

/// Every call has its result and every result its call, the call first.
fn pairs_whole(messages: &[AgentMessage]) -> bool {
    let (calls, results) = (call_ids(messages), result_ids(messages));
    let called: HashSet<&String> = calls.iter().collect();
    let answered: HashSet<&String> = results.iter().collect();
    let first_call = |id: &str| messages.iter().position(|m| m.tool_calls().iter().any(|c| c.id == id));
    let first_result = |id: &str| messages.iter().position(|m| m.role() == Role::Tool && m.tool_call_id() == Some(id));
    called == answered && calls.iter().all(|id| first_call(id) < first_result(id))
}

fn texts(messages: &[AgentMessage]) -> Vec<String> {
    messages.iter().map(AgentMessage::text).collect()
}

fn valid_summary(tag: &str) -> String {
    format!(
        "## Goal\n- {tag}\n\n## Constraints & Preferences\n- (none)\n\n## Progress\n### Done\n- parsed {tag}\n\n### In Progress\n- (none)\n\n### Blocked\n- (none)\n\n## Key Decisions\n- (none)\n\n## Next Steps\n- (none)\n\n## Critical Context\n- (none)\n\n## Relevant Files\n- (none)"
    )
}

fn conversation() -> Vec<AgentMessage> {
    let mut messages = vec![
        system("system rules"),
        AgentMessage::user("old question"),
        AgentMessage::assistant("old answer", Vec::new()),
        AgentMessage::user("second request"),
    ];
    messages.extend(group("c1", "file text"));
    messages.push(AgentMessage::assistant("final text", Vec::new()));
    messages.push(AgentMessage::user("current request"));
    messages
}

// ---- what is kept, summarised and dropped ------------------------------------------------------------------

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

// ---- attachments across a rebuild --------------------------------------------------------------------------

/// A message whose text mentions ATTACHMENT carries a stored attachment worth 7,000 tokens; carried by
/// reference it is one short line.
struct Stored {
    referencable: bool,
}

#[async_trait]
impl AttachmentSeam for Stored {
    async fn reference_media(&self, message: &AgentMessage) -> AgentMessage {
        if !message.text().contains("ATTACHMENT") {
            return message.clone();
        }
        let mut out = message.clone();
        out.message.content = Content::Text("[attachment by reference]".into());
        out
    }
    fn has_referencable_media(&self, message: &AgentMessage) -> bool {
        self.referencable && message.text().contains("ATTACHMENT")
    }
    fn attachment_tokens(&self, message: &AgentMessage) -> u64 {
        if message.text().contains("ATTACHMENT") { 7_000 } else { 0 }
    }
}

#[tokio::test]
async fn earlier_requests_travel_their_attachments_by_reference_and_the_latest_keeps_them_while_it_fits() {
    fresh!(_meter, ctx, &Stored { referencable: true });
    let messages =
        vec![AgentMessage::user("first ATTACHMENT inline"), AgentMessage::assistant("seen", Vec::new()), AgentMessage::user("second ATTACHMENT inline")];
    let kept = options("");
    let result = fresh_context_compact_messages(&ctx, &messages, 50_000, &kept).await.unwrap();
    assert_eq!(texts(&result.messages), ["[attachment by reference]", "seen", "second ATTACHMENT inline"], "only the earlier request is projected");
}

#[tokio::test]
async fn the_latest_requests_attachments_go_by_reference_when_they_are_what_does_not_fit_and_otherwise_the_error_names_them() {
    let latest = format!("ATTACHMENT {}", "word ".repeat(10_000));
    let messages = vec![AgentMessage::user("hello"), AgentMessage::assistant("hi", Vec::new()), AgentMessage::user(latest)];
    {
        fresh!(_meter, ctx, &Stored { referencable: true });
        let result = fresh_context_compact_messages(&ctx, &messages, 5_000, &options("")).await.expect("by reference it fits");
        assert_eq!(result.messages.last().map(AgentMessage::text).as_deref(), Some("[attachment by reference]"));
    }
    {
        fresh!(_meter, ctx, &Stored { referencable: false });
        let Err(FreshError::LatestTurnExceeds(text)) = fresh_context_compact_messages(&ctx, &messages, 5_000, &options("")).await else {
            panic!("not refused")
        };
        assert!(text.contains("Its attachments alone are about 7,000 tokens."), "{text}");
    }
}

// ---- the handoff summary run --------------------------------------------------------------------------------

struct Scripted {
    responses: Vec<String>,
    sent: Mutex<Vec<(String, String, String, Option<u64>)>>,
    stop: Option<StopReason>,
    tool_call: bool,
}

impl Scripted {
    fn answering(responses: Vec<String>) -> Self {
        Self { responses, sent: Mutex::new(Vec::new()), stop: Some(StopReason::EndTurn), tool_call: false }
    }
    fn prompts(&self) -> Vec<String> {
        self.sent.lock().unwrap().iter().map(|s| s.1.clone()).collect()
    }
}

#[async_trait]
impl SummarySender for Scripted {
    async fn send(&self, system: &str, prompt: &str, call: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
        let mut sent = self.sent.lock().unwrap();
        let index = sent.len();
        sent.push((system.to_owned(), prompt.to_owned(), call.model.clone(), call.max_output_tokens));
        let text = self.responses.get(index).or(self.responses.last()).cloned().unwrap_or_default();
        Ok(SummaryResponse {
            text,
            tool_call: self.tool_call,
            stop: self.stop.clone(),
            usage: Some(Usage { input_tokens: 10, output_tokens: 5, cache_read_tokens: 1, cache_write_tokens: 2, ..Usage::default() }),
            input_excludes_cache: false,
        })
    }
}

struct Cancelled;
#[async_trait]
impl SummarySender for Cancelled {
    async fn send(&self, _: &str, _: &str, _: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
        Err(SummaryFailure::Aborted)
    }
}

fn input<'a>(sender: &'a dyn SummarySender, input_budget_tokens: u64) -> HandoffInput<'a> {
    HandoffInput {
        sender,
        model: "opus",
        provider_name: Some("anthropic"),
        budget_tokens: 100_000,
        reserve_tokens: 0,
        input_budget_tokens,
        max_output_tokens: Some(4_096),
        fast: false,
        active_request: None,
        call_timeout: None,
    }
}

fn dialogue() -> Vec<AgentMessage> {
    vec![AgentMessage::user("fix the parser in src/lib.rs"), AgentMessage::assistant("working on it", Vec::new()), AgentMessage::user("now run the tests")]
}

#[tokio::test]
async fn a_short_conversation_is_summarised_in_one_call_and_a_complete_answer_is_kept_as_written() {
    fresh!(_meter, ctx, &NoAttachments);
    let sender = Scripted::answering(vec![format!("\n{}\n", valid_summary("one"))]);
    let got = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&sender, 0)).await.expect("summary");
    assert_eq!((got.calls, got.repaired), (1, false));
    assert_eq!(got.summary, valid_summary("one"));
    assert_eq!(got.stop, Some(StopReason::EndTurn));
    let usage = got.usage.expect("usage");
    assert_eq!((usage.input_tokens, usage.output_tokens, usage.cache_read_tokens, usage.cache_write_tokens), (10, 5, 1, 2));
    let sent = sender.sent.lock().unwrap();
    assert_eq!(sent[0].0, COMPACTION_SYSTEM_PROMPT);
    assert_eq!(sent[0].1, build_compaction_prompt(&dialogue(), None), "the whole history, in order, as the prompt");
    assert_eq!((sent[0].2.as_str(), sent[0].3), ("opus", Some(4_096)));
}

#[tokio::test]
async fn an_answer_missing_sections_is_repaired_into_the_required_structure() {
    fresh!(_meter, ctx, &NoAttachments);
    let sender = Scripted::answering(vec!["The parser was fixed in src/lib.rs.".to_owned()]);
    let got = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&sender, 0)).await.expect("summary");
    assert!(got.repaired);
    assert!(summary_is_schema_valid(&got.summary), "{}", got.summary);
    assert!(got.summary.contains("- The parser was fixed in src/lib.rs."), "what the model said is kept");
    assert!(got.summary.contains("## Goal\n- now run the tests"), "the goal comes from the latest request");
}

#[tokio::test]
async fn a_history_larger_than_one_call_is_summarised_in_batches_each_updating_the_running_summary() {
    fresh!(meter, ctx, &NoAttachments);
    let messages: Vec<AgentMessage> = (0..6)
        .map(|n| {
            if n % 2 == 0 {
                AgentMessage::user(format!("MARKER-{n} {}", "word ".repeat(240)))
            } else {
                AgentMessage::assistant(format!("MARKER-{n} {}", "word ".repeat(240)), Vec::new())
            }
        })
        .collect();
    // Room for the prompt of the first two messages and not of three.
    let mut system_message = AgentMessage::user(COMPACTION_SYSTEM_PROMPT);
    system_message.message.role = Role::System;
    let two = meter.messages(&[system_message, AgentMessage::user(build_compaction_prompt(&messages[..2], None))]);
    let budget = (two as f64 / 0.85).ceil() as u64 + 1;
    let sender = Scripted::answering((0..6).map(|n| valid_summary(&format!("step{n}"))).collect());
    let got = generate_fresh_handoff_summary(&ctx, &messages, &input(&sender, budget)).await.expect("summary");
    let prompts = sender.prompts();
    assert!(prompts.len() >= 3 && prompts.len() <= 6, "{}", prompts.len());
    assert_eq!(u64::from(got.calls), prompts.len() as u64);
    // Every message is summarised once, in order.
    let mut last = None;
    for n in 0..6 {
        let at: Vec<usize> = prompts.iter().enumerate().filter(|(_, p)| p.contains(&format!("MARKER-{n} "))).map(|(i, _)| i).collect();
        assert_eq!(at.len(), 1, "MARKER-{n} in calls {at:?}");
        assert!(last.is_none_or(|l| l <= at[0]));
        last = Some(at[0]);
    }
    // Each later call carries the summary the previous call wrote.
    assert!(!prompts[0].contains("<previous-summary>"));
    for (index, prompt) in prompts.iter().enumerate().skip(1) {
        assert!(prompt.contains(&format!("<previous-summary>\n{}\n</previous-summary>", valid_summary(&format!("step{}", index - 1)))), "call {index}");
    }
    assert_eq!(got.summary, valid_summary(&format!("step{}", prompts.len() - 1)), "the last call's answer is the summary");
    let usage = got.usage.unwrap();
    assert_eq!(usage.output_tokens, 5 * prompts.len() as u64, "every call's usage is summed");
}

#[tokio::test]
async fn a_refused_filtered_or_tool_call_summary_is_a_failed_compaction_never_a_repaired_summary() {
    fresh!(_meter, ctx, &NoAttachments);
    let complete = valid_summary("done");
    for (text, stop, tool_call, wants) in [
        (complete.clone(), StopReason::Other("content_filter".into()), false, "did not end naturally"),
        (String::new(), StopReason::Other("content_filter".into()), false, "did not end naturally"),
        (complete.clone(), StopReason::EndTurn, true, "the model answered with a tool call"),
        (String::new(), StopReason::EndTurn, false, "returned empty output"),
    ] {
        let sender = Scripted { responses: vec![text], sent: Mutex::new(Vec::new()), stop: Some(stop), tool_call };
        let error = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&sender, 0)).await.expect_err("rejected");
        assert!(format!("{error:?}").contains(wants), "{error:?}");
    }
}

/// The summary call answered on the openai-chat wire with `sse`, decoded and folded as a real send does.
struct ChatWire(String);

#[async_trait]
impl SummarySender for ChatWire {
    async fn send(&self, _: &str, _: &str, _: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
        use mixdog_agent::repair::ToolCallIds;
        use mixdog_agent::response::ResponseBuilder;
        use mixdog_ai::providers::compat::profile::CredentialKind;
        use mixdog_ai::providers::compat::{CompatChatCodec, CompatConfig, CompatProfile};
        use mixdog_core_api::domain::provider::{ModelRequest, RequestOptions, WireCodec};
        let profile = CompatProfile::plain("custom-test", "https://llm.example.test/v1", CredentialKind::StaticKey { reauth_on_401: false });
        let codec = CompatChatCodec::new(profile, CompatConfig::default());
        let request = ModelRequest { model: "m".into(), messages: Vec::new(), tools: Vec::new(), options: RequestOptions::default() };
        let mut decoder = codec.decoder(&request);
        let mut events = decoder.feed(self.0.as_bytes()).expect("feeds");
        events.extend(decoder.finish().expect("finishes"));
        let mut builder = ResponseBuilder::new("m", ToolCallIds::new(&[]));
        events.into_iter().for_each(|event| builder.push(event));
        let response = builder.finish();
        Ok(SummaryResponse {
            text: response.content,
            tool_call: !response.tool_calls.is_empty(),
            stop: response.stop,
            usage: None,
            input_excludes_cache: false,
        })
    }
}

fn chat_sse(delta: Value, finish_reason: &str) -> String {
    let chunk = |delta: Value, finish: Value| format!("data: {}\n\n", json!({"choices": [{"index": 0, "delta": delta, "finish_reason": finish}]}));
    format!("{}{}data: [DONE]\n\n", chunk(delta, Value::Null), chunk(json!({}), json!(finish_reason)))
}

#[tokio::test]
async fn an_openai_chat_summary_that_finished_with_stop_is_accepted_and_length_or_tool_call_is_refused() {
    fresh!(_meter, ctx, &NoAttachments);
    let complete = valid_summary("chat");
    let stopped = ChatWire(chat_sse(json!({"role": "assistant", "content": complete}), "stop"));
    let got = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&stopped, 0)).await.expect("a natural chat end is a summary");
    assert_eq!((got.summary.as_str(), got.repaired), (complete.as_str(), false));
    assert_eq!(got.stop, Some(StopReason::Other("stop".into())), "the wire's own stop is kept");
    let cut = ChatWire(chat_sse(json!({"role": "assistant", "content": "The parser was fixed in src/lib.rs."}), "length"));
    let cut_err = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&cut, 0)).await.expect_err("length truncation fails this route");
    assert!(matches!(cut_err, SummaryFailure::NextRoute(ref m) if m.contains("truncated by the output limit")), "{cut_err:?}");
    let call = json!({"tool_calls": [{"index": 0, "id": "call_1", "type": "function", "function": {"name": "lookup", "arguments": "{}"}}]});
    let error = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&ChatWire(chat_sse(call, "tool_calls")), 0)).await.expect_err("refused");
    assert!(matches!(error, SummaryFailure::NextRoute(ref m) if m.contains("compact summary rejected")), "{error:?}");
}

/// A warm session whose fork answers `stop` with `text`.
struct WarmFork {
    text: String,
    stop: StopReason,
}

#[async_trait]
impl summary_run::ForkSource for WarmFork {
    fn warm(&self) -> bool {
        true
    }
    fn request(&self) -> Option<summary_run::ForkRequest> {
        Some(summary_run::ForkRequest { provider_name: "p".into(), model: "m".into(), prompt_tokens: 10, shared_prefix_messages: 1 })
    }
    async fn send(&self, _: &summary_run::SummaryRoute) -> Result<SummaryResponse, SummaryFailure> {
        Ok(SummaryResponse {
            text: self.text.clone(),
            tool_call: false,
            stop: Some(self.stop.clone()),
            usage: Some(Usage { input_tokens: 100, output_tokens: 7, ..Usage::default() }),
            input_excludes_cache: false,
        })
    }
}

struct OwnRoute(Arc<Scripted>);

#[async_trait]
impl summary_run::RouteResolver for OwnRoute {
    async fn resolve(&self, step: summary_run::RouteStep) -> Result<Option<summary_run::SummaryRoute>, SummaryFailure> {
        Ok(Some(summary_run::SummaryRoute {
            step,
            provider_name: "p".into(),
            model: "m".into(),
            context_window: 200_000,
            calibration: 1.0,
            fast: false,
            effort: None,
            sender: self.0.clone(),
        }))
    }
}

async fn plan_with_fork(fork: WarmFork, isolated: Arc<Scripted>) -> Result<(summary_run::RouteStep, summary_run::Generated), CompactError> {
    fresh!(_meter, ctx, &NoAttachments);
    let messages = dialogue();
    let resolver = OwnRoute(isolated);
    let cx = summary_run::SummarizeContext {
        fresh: &ctx,
        fork: &fork,
        resolver: &resolver,
        reserve_tokens: 0,
        compact_budget_tokens: 100_000,
        hard_budget_tokens: 100_000,
        context_window: 200_000,
        conversation_input: &messages,
        active_request: None,
        timeout_ms: None,
    };
    let plan = summary_run::plan(summary_run::SummaryMode::Session, true);
    summary_run::summarize_on_plan(&cx, &plan).await
}

/// The conversation's own route and a lighter Maintainer, each with its own sender.
struct TwoRoutes {
    own: Arc<Scripted>,
    maintainer: Arc<Scripted>,
}

#[async_trait]
impl summary_run::RouteResolver for TwoRoutes {
    async fn resolve(&self, step: summary_run::RouteStep) -> Result<Option<summary_run::SummaryRoute>, SummaryFailure> {
        use mixdog_agent::compact::summary_run::RouteStep;
        let (model, sender) = match step {
            RouteStep::Session => ("m", self.own.clone()),
            RouteStep::Maintainer => ("light", self.maintainer.clone()),
            RouteStep::Lighter => return Ok(None),
        };
        Ok(Some(summary_run::SummaryRoute {
            step,
            provider_name: "p".into(),
            model: model.into(),
            context_window: 200_000,
            calibration: 1.0,
            fast: false,
            effort: None,
            sender,
        }))
    }
}

#[tokio::test]
async fn a_smart_summary_whose_warm_fork_wrote_nothing_is_written_by_the_maintainer_not_the_conversations_model() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;
    fresh!(_meter, ctx, &NoAttachments);
    let messages = dialogue();
    let routes =
        TwoRoutes { own: Arc::new(Scripted::answering(vec![valid_summary("own")])), maintainer: Arc::new(Scripted::answering(vec![valid_summary("light")])) };
    let fork = WarmFork { text: String::new(), stop: StopReason::EndTurn };
    let cx = summary_run::SummarizeContext {
        fresh: &ctx,
        fork: &fork,
        resolver: &routes,
        reserve_tokens: 0,
        compact_budget_tokens: 100_000,
        hard_budget_tokens: 100_000,
        context_window: 200_000,
        conversation_input: &messages,
        active_request: None,
        timeout_ms: None,
    };
    let (step, got) = summary_run::summarize_on_plan(&cx, &summary_run::plan(SummaryMode::Smart, true)).await.expect("written");
    assert_eq!((step, got.model.as_str(), got.summary), (RouteStep::Maintainer, "light", valid_summary("light")));
    assert_eq!((got.mode, got.shared_prefix_fallback), ("isolated", Some("empty")));
    assert_eq!((routes.maintainer.prompts().len(), routes.own.prompts().len()), (1, 0), "the uncached request never goes to the conversation's model");
    let usage = got.usage.expect("usage");
    assert_eq!((usage.input_tokens, usage.output_tokens), (110, 12), "the fork's usage is kept with the isolated call's");

    // A fork that writes the summary is the conversation's own, with no other request.
    let routes =
        TwoRoutes { own: Arc::new(Scripted::answering(vec![valid_summary("own")])), maintainer: Arc::new(Scripted::answering(vec![valid_summary("light")])) };
    let fork = WarmFork { text: valid_summary("fork"), stop: StopReason::EndTurn };
    let cx = summary_run::SummarizeContext { fork: &fork, resolver: &routes, ..cx };
    let (step, got) = summary_run::summarize_on_plan(&cx, &summary_run::plan(SummaryMode::Smart, true)).await.expect("written");
    assert_eq!((step, got.mode, got.model.as_str()), (RouteStep::Session, "shared-prefix", "m"));
    assert_eq!((routes.maintainer.prompts().len(), routes.own.prompts().len()), (0, 0));
}

/// A warm fork on an adapter whose input leaves the cache out; it reads 900 cached tokens and writes no summary.
struct CacheExcludingFork;

#[async_trait]
impl summary_run::ForkSource for CacheExcludingFork {
    fn warm(&self) -> bool {
        true
    }
    fn request(&self) -> Option<summary_run::ForkRequest> {
        Some(summary_run::ForkRequest { provider_name: "p".into(), model: "m".into(), prompt_tokens: 10, shared_prefix_messages: 1 })
    }
    async fn send(&self, _: &summary_run::SummaryRoute) -> Result<SummaryResponse, SummaryFailure> {
        Ok(SummaryResponse {
            text: String::new(),
            tool_call: false,
            stop: Some(StopReason::EndTurn),
            usage: Some(Usage { input_tokens: 100, output_tokens: 7, cache_read_tokens: 900, ..Usage::default() }),
            input_excludes_cache: true,
        })
    }
}

#[tokio::test]
async fn a_forks_usage_joins_the_writing_routes_in_that_routes_cache_convention() {
    use mixdog_agent::compact::summary_run::SummaryMode;
    fresh!(_meter, ctx, &NoAttachments);
    let messages = dialogue();
    // The Maintainer's adapter (`Scripted`) counts the cache inside its input.
    let routes =
        TwoRoutes { own: Arc::new(Scripted::answering(vec![valid_summary("own")])), maintainer: Arc::new(Scripted::answering(vec![valid_summary("light")])) };
    let cx = summary_run::SummarizeContext {
        fresh: &ctx,
        fork: &CacheExcludingFork,
        resolver: &routes,
        reserve_tokens: 0,
        compact_budget_tokens: 100_000,
        hard_budget_tokens: 100_000,
        context_window: 200_000,
        conversation_input: &messages,
        active_request: None,
        timeout_ms: None,
    };
    let (_, got) = summary_run::summarize_on_plan(&cx, &summary_run::plan(SummaryMode::Smart, true)).await.expect("written");
    let usage = got.usage.expect("usage");
    assert!(!got.input_excludes_cache);
    assert_eq!((usage.input_tokens, usage.cache_read_tokens, usage.output_tokens), (10 + 100 + 900, 1 + 900, 5 + 7), "the fork's cached read counts once");
}

#[tokio::test]
async fn a_warm_fork_that_ends_otherwise_than_naturally_or_by_the_output_limit_still_fails_the_compaction() {
    // Whether the refused fork carried text or none, the denial is final: no isolated retry follows it.
    for text in [valid_summary("fork"), String::new()] {
        let isolated = Arc::new(Scripted::answering(vec![valid_summary("isolated")]));
        let error = plan_with_fork(WarmFork { text, stop: StopReason::Other("content_filter".into()) }, isolated.clone()).await.err().expect("fails");
        assert!(format!("{error:?}").contains("did not end naturally"), "{error:?}");
        assert!(isolated.prompts().is_empty());
    }
}

#[tokio::test]
async fn a_warm_fork_that_ended_naturally_with_no_text_still_falls_back_to_the_isolated_summary() {
    let isolated = Arc::new(Scripted::answering(vec![valid_summary("isolated")]));
    let (_, got) = plan_with_fork(WarmFork { text: String::new(), stop: StopReason::EndTurn }, isolated.clone()).await.expect("falls back");
    assert_eq!((got.mode, got.shared_prefix_fallback), ("isolated", Some("empty")));
    assert_eq!(isolated.prompts().len(), 1);
}

#[tokio::test]
async fn an_isolated_summary_cut_by_the_output_limit_fails_that_route_for_next_route_without_a_retry() {
    fresh!(_meter, ctx, &NoAttachments);
    let sender = Scripted {
        responses: vec!["The parser was fixed in src/lib.rs.".to_owned()],
        sent: Mutex::new(Vec::new()),
        stop: Some(StopReason::MaxTokens),
        tool_call: false,
    };
    let error = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&sender, 0)).await.expect_err("length cut fails this route");
    assert!(matches!(error, SummaryFailure::NextRoute(ref m) if m.contains("truncated by the output limit")), "{error:?}");
    assert_eq!(sender.prompts().len(), 1, "a cut answer is not retried on the same route");
}

#[tokio::test]
async fn an_isolated_summary_cut_by_the_output_limit_with_no_text_fails_that_route_for_next_route() {
    fresh!(_meter, ctx, &NoAttachments);
    let sender = Scripted { responses: vec![String::new()], sent: Mutex::new(Vec::new()), stop: Some(StopReason::MaxTokens), tool_call: false };
    let error = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&sender, 0)).await.expect_err("length cut fails this route");
    assert!(matches!(error, SummaryFailure::NextRoute(ref m) if m.contains("truncated by the output limit")), "{error:?}");
    assert_eq!(sender.prompts().len(), 1);
}

#[tokio::test]
async fn a_warm_fork_cut_by_the_output_limit_keeps_its_text_repaired_and_its_stop_without_an_isolated_retry() {
    let isolated = Arc::new(Scripted::answering(vec![valid_summary("isolated")]));
    let (_, got) =
        plan_with_fork(WarmFork { text: "The parser was fixed in src/lib.rs.".into(), stop: StopReason::MaxTokens }, isolated.clone()).await.expect("accepted");
    assert_eq!((got.mode, got.shared_prefix_fallback), ("shared-prefix", None));
    assert!(got.repaired);
    assert!(summary_is_schema_valid(&got.summary), "{}", got.summary);
    assert!(got.summary.contains("- The parser was fixed in src/lib.rs."), "{}", got.summary);
    assert_eq!(got.stop, Some(StopReason::MaxTokens));
    assert!(isolated.prompts().is_empty(), "no isolated request follows");
    let usage = got.usage.expect("usage");
    assert_eq!((usage.input_tokens, usage.output_tokens), (100, 7));
}

#[tokio::test]
async fn a_warm_fork_cut_by_the_output_limit_with_no_text_follows_the_empty_fallback() {
    // Session mode: warm fork cut with no text falls back to an isolated request on the same route.
    let isolated = Arc::new(Scripted::answering(vec![valid_summary("isolated")]));
    let (_, got) = plan_with_fork(WarmFork { text: String::new(), stop: StopReason::MaxTokens }, isolated.clone()).await.expect("falls back");
    assert_eq!((got.mode, got.shared_prefix_fallback), ("isolated", Some("empty")));
    assert_eq!(got.summary, valid_summary("isolated"));
    assert_eq!(isolated.prompts().len(), 1);
    let usage = got.usage.expect("usage");
    assert_eq!((usage.input_tokens, usage.output_tokens), (110, 12));

    // Smart mode with no distinct Maintainer/Lighter route: Session is not marked tried and still succeeds isolated.
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;
    fresh!(_meter, ctx, &NoAttachments);
    let messages = dialogue();
    let own = Arc::new(Scripted::answering(vec![valid_summary("smart-own-isolated")]));
    let resolver =
        MapResolver(vec![RouteSpec { step: RouteStep::Session, provider: "p", model: "m", context_window: 200_000, calibration: 1.0, sender: own.clone() }]);
    let fork = WarmFork { text: String::new(), stop: StopReason::MaxTokens };
    let cx = summary_run::SummarizeContext {
        fresh: &ctx,
        fork: &fork,
        resolver: &resolver,
        reserve_tokens: 0,
        compact_budget_tokens: 100_000,
        hard_budget_tokens: 100_000,
        context_window: 200_000,
        conversation_input: &messages,
        active_request: None,
        timeout_ms: None,
    };
    let (step, got) = summary_run::summarize_on_plan(&cx, &summary_run::plan(SummaryMode::Smart, true)).await.expect("smart falls back to session isolated");
    assert_eq!((step, got.mode, got.shared_prefix_fallback), (RouteStep::Session, "isolated", Some("empty")));
    assert_eq!(got.summary, valid_summary("smart-own-isolated"));
    assert_eq!(own.prompts().len(), 1);
    let usage = got.usage.expect("usage");
    assert_eq!((usage.input_tokens, usage.output_tokens), (110, 12));
}

#[tokio::test]
async fn a_cancelled_summary_call_is_a_cancellation_not_a_failure_and_an_empty_history_is_refused() {
    fresh!(_meter, ctx, &NoAttachments);
    let error = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&Cancelled, 0)).await.expect_err("aborted");
    assert!(matches!(error, SummaryFailure::Aborted));
    assert!(matches!(CompactError::from(error), CompactError::Aborted));
    let nothing = generate_fresh_handoff_summary(&ctx, &[system("rules")], &input(&Cancelled, 0)).await.expect_err("nothing to summarise");
    assert!(format!("{nothing:?}").contains("no compactable session history"), "{nothing:?}");
}

// ---- the compactor ---------------------------------------------------------------------------------------

struct Writes {
    text: String,
    delay_ms: u64,
}

#[async_trait]
impl HandoffSource for Writes {
    async fn triggered(&self, _: &[AgentMessage]) -> bool {
        !self.text.is_empty()
    }
    async fn handoff(&self, _: &[AgentMessage], _: u64) -> Result<Handoff, CompactError> {
        mixdog_rt::time::sleep(std::time::Duration::from_millis(self.delay_ms)).await;
        let usage = Usage { input_tokens: 10, output_tokens: 5, ..Usage::default() };
        Ok(Handoff { text: self.text.clone(), usage: Some(usage), input_excludes_cache: false, summary_ms: 33.0, route: None })
    }
}

fn compactor(summary: Option<Writes>) -> FreshCompactor {
    FreshCompactor {
        parts: Arc::new(FreshParts {
            media: Arc::new(TextOnly),
            replay_owner: replay_owner(),
            rows: Arc::new(Rows),
            archive: Arc::new(PreviewArchive { session: "s".into() }),
            attachments: Arc::new(NoAttachments),
            redactor: Arc::new(NoRedaction),
            blobs: Arc::new(NoBlobs),
            skills: None,
        }),
        triggers: None,
        summary: summary.map(|s| Arc::new(s) as Arc<dyn HandoffSource>),
        config: CompactorConfig { context_window: 100_000, ..CompactorConfig::default() },
    }
}

fn request(messages: &[AgentMessage], require_reduction: bool) -> CompactRequest<'_> {
    CompactRequest {
        messages,
        budget_tokens: 50_000,
        trigger: CompactTrigger::Auto,
        require_reduction,
        reference_latest_attachments: false,
        active_turn: false,
        latest_user_prefix: "",
    }
}

#[tokio::test]
async fn compaction_keeps_the_current_used_skill_and_retires_an_unavailable_load() {
    use mixdog_agent::compact::skills::{CurrentSkill, CurrentSkillResult, CurrentSkills};

    struct Skills;
    #[async_trait]
    impl CurrentSkills for Skills {
        async fn resolve(&self, name: &str, _: bool) -> Result<Option<CurrentSkill>, String> {
            Ok((name == "active").then(|| CurrentSkill {
                body: "<skill>\n<name>active</name>\ncurrent instructions\n</skill>".to_owned(),
                tools: Vec::new(),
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
    let bodies = mixdog_agent::skill_update::latest_skill_bodies(&first.messages);
    assert_eq!(bodies.len(), 1);
    assert_eq!(bodies[0].body, "<skill>\n<name>active</name>\ncurrent instructions\n</skill>");
    let result = first.messages.iter().find(|m| m.tool_call_id() == Some("retired")).unwrap();
    assert!(result.text().contains("no longer available"));
    assert!(result.message.native_tool_search.is_none());

    let second = compactor.compact(request(&first.messages, false)).await.unwrap();
    let second_bodies = mixdog_agent::skill_update::latest_skill_bodies(&second.messages);
    assert_eq!(second_bodies.len(), 1);
    assert_eq!(second_bodies[0].body, "<skill>\n<name>active</name>\ncurrent instructions\n</skill>");
    assert!(second.messages.iter().all(|m| m.source != Some(Source::CompactSkillReload)));
}

#[tokio::test]
async fn an_instruction_only_skill_survives_two_compactions_within_budget_without_a_reload_line() {
    use mixdog_agent::compact::skills::{CurrentSkill, CurrentSkillResult, CurrentSkills};

    struct InstructionOnlySkill;
    #[async_trait]
    impl CurrentSkills for InstructionOnlySkill {
        async fn resolve(&self, name: &str, _: bool) -> Result<Option<CurrentSkill>, String> {
            Ok((name == "mixdog-tests").then(|| CurrentSkill {
                body: "<skill>\n<name>mixdog-tests</name>\nRun cargo only through cargo-gate.\n</skill>".to_owned(),
                tools: Vec::new(),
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
    let bodies = mixdog_agent::skill_update::latest_skill_bodies(&second.messages);
    assert_eq!(bodies.len(), 1, "instruction-only skill body must remain after two compactions within budget");
    assert_eq!(bodies[0].name, "mixdog-tests");
    assert!(
        second.messages.iter().all(|m| m.source != Some(Source::CompactSkillReload)),
        "no reload line should appear when the skill body fits the skill budget"
    );
}

struct LinkedToolSkill(Mutex<Vec<String>>);

#[async_trait]
impl mixdog_agent::compact::skills::CurrentSkills for LinkedToolSkill {
    async fn resolve(&self, _: &str, _: bool) -> Result<Option<mixdog_agent::compact::skills::CurrentSkill>, String> {
        use mixdog_agent::compact::skills::{CurrentSkill, CurrentSkillResult};
        Ok(Some(CurrentSkill {
            body: "<skill>\n<name>alpha</name>\nUse the linked tool.\n</skill>".to_owned(),
            tools: vec!["linked".to_owned()],
            result: Some(CurrentSkillResult {
                summary: "Loaded skill: alpha".to_owned(),
                native: Some(json!({
                    "provider": "openai", "toolReferences": ["linked"],
                    "openaiTools": [{
                        "name": "linked", "type": "function", "defer_loading": true,
                        "description": "long schema documentation ".repeat(10_000)
                    }]
                })),
            }),
        }))
    }
    async fn activate(&self, name: &str, _: &str) -> Result<(), String> {
        self.0.lock().unwrap().push(name.to_owned());
        Ok(())
    }
}

fn linked_tool_compactor() -> (FreshCompactor, Arc<LinkedToolSkill>) {
    let skills = Arc::new(LinkedToolSkill(Mutex::new(Vec::new())));
    let mut compactor = compactor(None);
    Arc::get_mut(&mut compactor.parts).unwrap().skills = Some(skills.clone());
    (compactor, skills)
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
                tools: vec!["read".to_owned()],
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

fn with_ids(messages: Vec<AgentMessage>) -> Vec<AgentMessage> {
    messages
        .into_iter()
        .enumerate()
        .map(|(n, mut m)| {
            m.message_id = Some(format!("m{n}"));
            m
        })
        .collect()
}

#[tokio::test]
async fn a_compaction_reports_the_summarys_usage_and_the_ids_that_left_the_context() {
    let messages = with_ids(conversation());
    let output = compactor(Some(Writes { text: valid_summary("g"), delay_ms: 0 })).compact(request(&messages, false)).await.expect("compacted");
    assert!(!output.skipped);
    assert_eq!(output.usage.map(|u| (u.input_tokens, u.output_tokens)), Some((10, 5)));
    assert_eq!(output.summary_ms, Some(33.0));
    assert_eq!(output.dropped_count, 2);
    let dropped = output.dropped.expect("the transcript showed those rows");
    assert_eq!(dropped.message_ids, ["m1", "m2"], "the old question and its answer left; the rest stayed");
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

// ---- the pressure state across a compaction -------------------------------------------------------------

static NULL: Value = Value::Null;

fn status<'a>(session: &'a Header, messages: &'a [AgentMessage], meter: &'a MessageMeter<'a>, signer: &'a TranscriptSigner<'a>) -> StatusInput<'a> {
    StatusInput {
        session,
        route: Route { provider: "openai", model: "m", context_window: Value::Null },
        cwd: Value::Null,
        mode: Value::Null,
        messages,
        active: true,
        request_tools: RequestTools::default(),
        session_tools: RequestTools::default(),
        tool_breakdown: &NULL,
        agent_mode: false,
        meter,
        signer,
        env: &NoVars,
    }
}

fn header(value: Value) -> Header {
    value.as_object().unwrap().clone()
}

#[test]
fn a_providers_reading_describes_only_the_prefix_it_was_taken_for_and_the_route_it_was_taken_on() {
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let signer = TranscriptSigner { meter: &meter, images: &NoImages, rows: &Rows };
    let books = Books { signer: &signer, native: &[], agent_mode: false, env: &NoVars };
    let sent = [AgentMessage::user("the request")];
    let mut session = header(json!({ "provider": "openai", "model": "m", "contextWindow": 500_000, "compactBoundaryTokens": 500_000 }));
    let call =
        json!({ "source": "provider_send", "deltaInput": 300_000, "deltaOutput": 1_000, "deltaCachedRead": 0, "deltaCacheWrite": 0, "deltaPrompt": 300_000 });
    usage_change(&session, &call, &sent, &[], Some(&books), false, 1.0, 2.0).unwrap().apply(&mut session);
    let grown = [sent[0].clone(), AgentMessage::assistant("answer", Vec::new()), AgentMessage::user("next")];
    let reading = send_pressure(&session, &grown, &[], &books);
    let growth = meter.messages(&grown[1..]);
    let tokens = reading.tokens.expect("the reading prices the grown transcript");
    assert!(tokens >= 300_000 + growth, "the reading plus what was added since: {tokens}");
    assert_eq!(reading.reading, Some(300_000));
    // Another first message is another transcript: the reading no longer describes it.
    let edited = [AgentMessage::user("a different request"), grown[1].clone(), grown[2].clone()];
    assert_eq!(send_pressure(&session, &edited, &[], &books).tokens, None);
    // Another model is another route.
    session.insert("model".into(), json!("other"));
    assert_eq!(send_pressure(&session, &grown, &[], &books).tokens, None);
}

fn signed_checkpoint(signer: &TranscriptSigner<'_>, messages: &[AgentMessage], kind: Option<&str>) -> Value {
    let mut state = json!({
        "version": 1, "provider": "openai", "model": "m", "usedTokens": 80_000, "inputTokens": 79_000, "outputTokens": 1_000,
        "committedPrefixCount": 2, "turnMessageCount": 1,
        "committedPrefixSignature": signer.exact(&messages[..2]),
        "turnPrefixSignature": signer.exact(&messages[2..3]),
        "updatedAt": 5_000,
    });
    if let Some(kind) = kind {
        state["kind"] = json!(kind);
    }
    json!({ "contextState": state })
}

#[test]
fn a_restored_checkpoint_anchors_the_reading_only_to_the_transcript_it_was_saved_with() {
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let signer = TranscriptSigner { meter: &meter, images: &NoImages, rows: &Rows };
    let messages = [AgentMessage::user("one"), AgentMessage::assistant("two", Vec::new()), AgentMessage::user("three")];
    let session = header(json!({ "provider": "openai", "model": "m", "lastContextTokens": 1_234 }));
    let checkpoint = signed_checkpoint(&signer, &messages, None);
    let restored = restore_turn_checkpoint_context_state(&session, &messages, &checkpoint, &signer, 9_000.0);
    assert!(restored.anchored);
    let mut after = session.clone();
    restored.patch.apply(&mut after);
    assert_eq!(after["contextPressureBaselineTokens"], 80_000);
    assert_eq!(after["contextPressureBaselineMessageCount"], 3);
    assert_eq!(after["lastContextTokens"], 79_000, "the prompt the provider measured");
    assert_eq!(after["contextPressureBaselineSource"], "checkpoint_provider");
    assert_eq!(after["contextPressureBaselineUpdatedAt"], 5_000);

    // A transcript that is not the saved one leaves the retained reading marked unanchored.
    let changed = [messages[0].clone(), messages[1].clone(), AgentMessage::user("something else")];
    let restored = restore_turn_checkpoint_context_state(&session, &changed, &checkpoint, &signer, 9_000.0);
    assert!(!restored.anchored);
    let mut after = session.clone();
    restored.patch.apply(&mut after);
    assert_eq!(after["contextPressureUnanchoredAfterRestart"], true);
    // Another model's checkpoint is not this session's.
    let other = header(json!({ "provider": "openai", "model": "another" }));
    assert!(!restore_turn_checkpoint_context_state(&other, &messages, &checkpoint, &signer, 9_000.0).anchored);
}

#[test]
fn a_checkpoint_taken_right_after_a_compaction_restores_no_measured_prompt_and_keeps_its_snapshot() {
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let signer = TranscriptSigner { meter: &meter, images: &NoImages, rows: &Rows };
    let messages = [AgentMessage::user("one"), AgentMessage::assistant("two", Vec::new()), AgentMessage::user("three")];
    let mut checkpoint = signed_checkpoint(&signer, &messages, Some("post_compact"));
    checkpoint["contextState"]["usageSnapshot"] = json!({ "version": 1, "usageMetricsTurnId": "4", "usageMetricsEpoch": 2 });
    let session = header(json!({ "provider": "openai", "model": "m" }));
    let restored = restore_turn_checkpoint_context_state(&session, &messages, &checkpoint, &signer, 9_000.0);
    assert!(restored.anchored);
    let mut after = session.clone();
    restored.patch.apply(&mut after);
    assert_eq!(after["lastContextTokens"], 0, "no provider measured this prompt");
    assert_eq!(after["contextPressureBaselineSource"], "checkpoint_post_compact");
    assert_eq!(after["contextUsageSnapshot"]["usedTokens"], 80_000);
    assert_eq!((after["usageMetricsTurnId"].as_str(), after["usageMetricsEpoch"].as_u64()), (Some("4"), Some(2)));
}

#[test]
fn the_exact_signature_sees_every_change_and_the_shape_signature_survives_the_disk_round_trip() {
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let signer = TranscriptSigner { meter: &meter, images: &NoImages, rows: &Rows };
    let plain = [AgentMessage::user("a b"), AgentMessage::tool_text("c1", "out", ToolKind::Normal)];
    let spaced = [AgentMessage::user("a   b\n"), AgentMessage::tool_text("c1", "out", ToolKind::Normal)];
    let stored = [AgentMessage::user("a b [Image omitted from stored history: shot.png]"), AgentMessage::tool_text("c1", "out", ToolKind::Normal)];
    assert_ne!(signer.exact(&plain), signer.exact(&spaced));
    assert_eq!(signer.shape(&plain), signer.shape(&spaced), "whitespace does not survive the round trip");
    assert_ne!(signer.exact(&plain), signer.exact(&stored));
    let other_id = [AgentMessage::user("a b"), AgentMessage::tool_text("c2", "out", ToolKind::Normal)];
    assert_ne!(signer.shape(&plain), signer.shape(&other_id), "the call a result answers is part of it");
    assert_ne!(signer.exact(&plain[..1]), signer.exact(&plain), "a prefix is not the whole");
}

// ---- the commit -------------------------------------------------------------------------------------------

fn rows_of(messages: &[AgentMessage]) -> Vec<Value> {
    use mixdog_agent::compact::execution_tail::MessageRows;
    messages.iter().map(|m| Rows.row(m)).collect()
}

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

// ---- images ----------------------------------------------------------------------------------------------

#[test]
fn an_image_is_shown_to_the_model_inside_a_box_and_a_tiny_one_is_lifted_to_the_floor() {
    assert_eq!(target_dimensions(1000, 800), (1000, 800, false), "a small image is left as it is");
    let (w, h, enlarged) = target_dimensions(3000, 2000);
    assert!(!enlarged && w <= 1568 && h <= 1568);
    assert!(u64::from(w.div_ceil(28)) * u64::from(h.div_ceil(28)) <= 1568, "no more than 1568 patches of 28 pixels: {w}x{h}");
    assert!(w > h, "the aspect is kept");
    assert_eq!(target_dimensions(100, 400), (200, 800, true), "a short edge under 200 is lifted, which allows enlarging");
    assert_eq!(target_dimensions(50, 2000), (39, 1568, false), "unless that would pass the long-edge limit");
}

#[test]
fn the_note_for_a_resized_image_gives_both_sizes_and_the_factor_to_map_coordinates_back() {
    let note = superseding_metadata_text(ImageSize { width: 3000, height: 2000 }, ImageSize { width: 1500, height: 1000 });
    assert!(note.starts_with("[Image: 3000x2000, displayed at 1500x1000. Multiply coordinates by 2.00 to map to the original image.]"), "{note}");
    assert!(note.ends_with("These display dimensions supersede any earlier display-size annotation for the following image."));
}

/// A decoder that accepts the bytes of `good` and rejects every other image.
struct Decodes {
    good: Vec<u8>,
    machine_down: bool,
}

#[async_trait]
impl ImageCodec for Decodes {
    async fn probe(&self, _: &[u8]) -> Result<ImageSize, CodecError> {
        panic!("a small image is never re-encoded")
    }
    async fn jpeg(&self, _: &[u8], _: u32, _: u32, _: bool, _: u8) -> Result<Encoded, CodecError> {
        panic!("a small image is never re-encoded")
    }
    async fn validate(&self, bytes: &[u8], _: &str) -> Result<(), CodecError> {
        if self.machine_down {
            Err(CodecError::Environment(None))
        } else if bytes == self.good {
            Ok(())
        } else {
            Err(CodecError::Invalid)
        }
    }
}

#[tokio::test]
async fn a_small_image_is_kept_whatever_the_decoder_says_of_it_and_never_replaced_by_text() {
    let good = vec![1u8, 2, 3, 4, 5, 6];
    let compactor = ToolImageCompactor::new(Arc::new(Decodes { good: good.clone(), machine_down: false }));
    let ok = STANDARD.encode(&good);
    let broken = STANDARD.encode([9u8, 9, 9]);
    let outcome = |data: &str, mime: &str| {
        let compactor = &compactor;
        let (data, mime) = (data.to_owned(), mime.to_owned());
        async move { compactor.compact(&data, &mime).await }
    };
    assert!(matches!(outcome(&ok, "image/png").await, ImageOutcome::Keep));
    assert!(matches!(outcome(&ok, "image/png; charset=binary").await, ImageOutcome::Keep), "parameters are not part of the type");
    assert!(matches!(outcome(&ok, "").await, ImageOutcome::Keep), "a missing type reads as png");
    // The attachment store judges the picture and a send names a refused one; the compactor drops nothing.
    assert!(matches!(outcome(&broken, "image/jpeg").await, ImageOutcome::Keep));
    assert!(matches!(outcome(&ok, "IMAGE/SVG+XML").await, ImageOutcome::Keep));
    assert!(matches!(outcome("", "image/png").await, ImageOutcome::Keep), "nothing to judge");
    let down = ToolImageCompactor::new(Arc::new(Decodes { good, machine_down: true }));
    assert!(matches!(down.compact(&broken, "image/png").await, ImageOutcome::Keep), "a machine failure says nothing of the image: it stays for a retry");
}

// ---- the display figures ----------------------------------------------------------------------------------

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

// ---- isolated summary projection, bounds, routing, and incremental update ---------------------------------

struct ColdFork;
#[async_trait]
impl summary_run::ForkSource for ColdFork {
    fn warm(&self) -> bool {
        false
    }
    fn request(&self) -> Option<summary_run::ForkRequest> {
        None
    }
    async fn send(&self, _: &summary_run::SummaryRoute) -> Result<SummaryResponse, SummaryFailure> {
        panic!("cold fork does not send")
    }
}

struct RouteSpec {
    step: summary_run::RouteStep,
    provider: &'static str,
    model: &'static str,
    context_window: u64,
    calibration: f64,
    sender: Arc<dyn SummarySender>,
}

struct MapResolver(Vec<RouteSpec>);
#[async_trait]
impl summary_run::RouteResolver for MapResolver {
    async fn resolve(&self, step: summary_run::RouteStep) -> Result<Option<summary_run::SummaryRoute>, SummaryFailure> {
        Ok(self.0.iter().find(|r| r.step == step).map(|r| summary_run::SummaryRoute {
            step: r.step,
            provider_name: r.provider.into(),
            model: r.model.into(),
            context_window: r.context_window,
            calibration: r.calibration,
            fast: false,
            effort: None,
            sender: r.sender.clone(),
        }))
    }
}

struct OutcomeSender {
    outcomes: Mutex<Vec<Result<SummaryResponse, SummaryFailure>>>,
    sent: Mutex<Vec<String>>,
}

impl OutcomeSender {
    fn with_outcomes(outcomes: Vec<Result<SummaryResponse, SummaryFailure>>) -> Self {
        Self { outcomes: Mutex::new(outcomes), sent: Mutex::new(Vec::new()) }
    }
    fn prompts(&self) -> Vec<String> {
        self.sent.lock().unwrap().clone()
    }
}

#[async_trait]
impl SummarySender for OutcomeSender {
    async fn send(&self, _: &str, prompt: &str, _: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
        self.sent.lock().unwrap().push(prompt.to_owned());
        let mut list = self.outcomes.lock().unwrap();
        if list.len() > 1 {
            list.remove(0)
        } else {
            match list.pop() {
                Some(outcome) => outcome,
                None => Ok(SummaryResponse {
                    text: valid_summary("default"),
                    tool_call: false,
                    stop: Some(StopReason::EndTurn),
                    usage: None,
                    input_excludes_cache: false,
                }),
            }
        }
    }
}

fn planned_handoff(
    mode: summary_run::SummaryMode,
    context_window: u64,
    threshold: u64,
    resolver: Arc<dyn summary_run::RouteResolver>,
) -> mixdog_agent::compact::compactor::PlannedHandoff {
    use mixdog_agent::compact::compactor::PlannedHandoff;
    use mixdog_agent::compact::compactor::SummaryConfig;
    PlannedHandoff {
        parts: Arc::new(FreshParts {
            media: Arc::new(TextOnly),
            replay_owner: replay_owner(),
            rows: Arc::new(Rows),
            archive: Arc::new(PreviewArchive { session: "s".into() }),
            attachments: Arc::new(NoAttachments),
            redactor: Arc::new(NoRedaction),
            blobs: Arc::new(NoBlobs),
            skills: None,
        }),
        fork: Arc::new(ColdFork),
        resolver,
        config: SummaryConfig {
            mode,
            reserve_tokens: 0,
            context_window,
            token_calibration: 1.0,
            conversation_threshold_tokens: Some(threshold),
            timeout_ms: None,
        },
    }
}

fn planned_compactor(mode: summary_run::SummaryMode, context_window: u64, threshold: u64, resolver: Arc<dyn summary_run::RouteResolver>) -> FreshCompactor {
    let handoff = planned_handoff(mode, context_window, threshold, resolver);
    FreshCompactor {
        parts: handoff.parts.clone(),
        triggers: None,
        summary: Some(Arc::new(handoff)),
        config: CompactorConfig { context_window, max_budget_tokens: context_window, ..CompactorConfig::default() },
    }
}

#[tokio::test]
async fn empty_assistant_text_delivers_decisive_outcome_past_300_and_tail_failure_with_args_and_task() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let sender = Arc::new(Scripted::answering(vec![valid_summary("auth-findings")]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "anthropic",
        model: "opus",
        context_window: 200_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let compactor = planned_compactor(SummaryMode::Session, 200_000, 1, resolver);
    let task = "Investigate why auth middleware rejects refresh tokens";
    let read_body = format!("{}\nDECISIVE_FINDING: middleware checks exp < now - 60\n{}", "padding_line\n".repeat(40), "tail_pad\n".repeat(20));
    let long_failure = format!("{}\nERR_REFRESH_CLOCK_SKEW: token expired by 61s", "log line with verbose output\n".repeat(320));
    let messages = vec![
        system("system rules"),
        AgentMessage::user(task),
        AgentMessage::assistant(
            String::new(),
            vec![
                call("c1", "read", json!({ "path": "src/auth/middleware.rs", "offset": 100 })),
                call("c2", "shell", json!({ "command": "cargo test auth::refresh" })),
            ],
        ),
        AgentMessage::tool_text("c1", &read_body, ToolKind::Normal),
        AgentMessage::tool_text("c2", &long_failure, ToolKind::Error),
    ];

    let output = compactor
        .compact(CompactRequest {
            messages: &messages,
            budget_tokens: 50_000,
            trigger: CompactTrigger::Auto,
            require_reduction: false,
            reference_latest_attachments: false,
            active_turn: true,
            latest_user_prefix: "",
        })
        .await
        .expect("compacts");

    let prompts = sender.prompts();
    assert_eq!(prompts.len(), 1);
    let prompt = &prompts[0];
    assert!(prompt.contains("<active-request>") && prompt.contains(task), "active request orientation missing: {prompt}");
    assert!(prompt.contains("src/auth/middleware.rs") && prompt.contains("\"offset\":100"), "read args missing: {prompt}");
    assert!(prompt.contains("DECISIVE_FINDING: middleware checks exp < now - 60"), "outcome past 300 units missing: {prompt}");
    assert!(prompt.contains("cargo test auth::refresh"), "shell args missing: {prompt}");
    assert!(prompt.contains("[tool result (failed): shell id=c2]"), "failed result label missing: {prompt}");
    assert!(prompt.contains("ERR_REFRESH_CLOCK_SKEW: token expired by 61s"), "tail failure reason missing: {prompt}");

    // The active request in the successor conversation is kept verbatim once (never replaced or duplicated).
    let task_rows: Vec<&AgentMessage> = output.messages.iter().filter(|m| m.role() == Role::User && m.text() == task).collect();
    assert_eq!(task_rows.len(), 1, "active request must stay verbatim once: {:?}", texts(&output.messages));
}

#[tokio::test]
async fn tool_projection_exact_6000_boundary_truthful_omission_marker_multiline_and_unicode() {
    use mixdog_agent::compact::conversation::SUMMARY_TOOL_MAX_CHARS;
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;
    use mixdog_js::utf16_len;

    let sender = Arc::new(Scripted::answering(vec![valid_summary("boundaries")]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "anthropic",
        model: "opus",
        context_window: 200_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let handoff = planned_handoff(SummaryMode::Session, 200_000, 1, resolver);

    // 1. Exact 6,000 UTF-16 units (both result and serialized string arguments): kept whole, no marker.
    let exact_res = "a".repeat(SUMMARY_TOOL_MAX_CHARS);
    let exact_arg = "b".repeat(SUMMARY_TOOL_MAX_CHARS);
    // 2. 6,001 UTF-16 units: 4,000 head + truthful 501-char omission marker + 1,500 tail.
    let over_res = format!("HEAD_START{}MID_DROP{}TAIL_END", "x".repeat(3_990), "m".repeat(493) + &"y".repeat(1_492));
    assert_eq!(utf16_len(&over_res), SUMMARY_TOOL_MAX_CHARS + 1);
    let over_arg = format!("ARG_HEAD{}ARG_TAIL", "z".repeat(SUMMARY_TOOL_MAX_CHARS - 15));
    assert_eq!(utf16_len(&over_arg), SUMMARY_TOOL_MAX_CHARS + 1);
    // 3. Multiline text with leading indentation preserved verbatim.
    let multiline = "    fn preserved_indent() {\n        let nested = \"kept\";\n    }";
    // 4. Unicode with Hangul and surrogate pairs straddling BOTH the 4,000 head cut and the len-1500 tail cut.
    //    3,999 '한' + '😀' (units 3999..4001) + 1,000 '가' + '🚀' (units 5001..5003) + 1,499 '나' = 6,502 UTF-16 units.
    //    head_end snaps from 4000 -> 3999; tail_start snaps from 5002 -> 5003; omitted = 5003 - 3999 = 1004.
    let unicode_body = format!("{}😀{}🚀{}", "한".repeat(3_999), "가".repeat(1_000), "나".repeat(1_499));
    assert_eq!(utf16_len(&unicode_body), 6_502);

    let messages = vec![
        AgentMessage::user("check boundaries"),
        AgentMessage::assistant(
            String::new(),
            vec![
                call("c_exact", "read", Value::String(exact_arg.clone())),
                call("c_over", "read", Value::String(over_arg)),
                call("c_ml", "read", json!({ "path": "indent.rs" })),
                call("c_uni", "read", json!({ "path": "uni.txt" })),
            ],
        ),
        AgentMessage::tool_text("c_exact", &exact_res, ToolKind::Normal),
        AgentMessage::tool_text("c_over", &over_res, ToolKind::Normal),
        AgentMessage::tool_text("c_ml", multiline, ToolKind::Normal),
        AgentMessage::tool_text("c_uni", &unicode_body, ToolKind::Normal),
    ];

    handoff.summarize(&messages, 50_000).await.expect("summarizes");
    let prompt = &sender.prompts()[0];

    let section = |marker: &str, next: Option<&str>| -> &str {
        let start = prompt.find(marker).unwrap_or_else(|| panic!("{marker} missing"));
        let rest = &prompt[start..];
        match next {
            Some(n) => &rest[..rest.find(n).unwrap_or_else(|| panic!("{n} missing"))],
            None => rest,
        }
    };

    let exact_sec = section("[tool call: read id=c_exact]", Some("[tool call: read id=c_over]"));
    assert!(exact_sec.contains(&exact_arg), "exact 6,000-unit args kept whole");
    assert!(exact_sec.contains(&exact_res), "exact 6,000-unit result kept whole");
    assert!(!exact_sec.contains("chars omitted"), "no omission marker at exact 6,000: {exact_sec}");

    let over_sec = section("[tool call: read id=c_over]", Some("[tool call: read id=c_ml]"));
    assert!(over_sec.contains("ARG_HEAD") && over_sec.contains("ARG_TAIL"), "args head and tail kept");
    assert!(over_sec.contains("HEAD_START") && over_sec.contains("TAIL_END"), "result head and tail kept");
    assert!(!over_sec.contains("MID_DROP"), "middle dropped");
    assert_eq!(over_sec.matches("… [501 chars omitted]").count(), 2, "truthful 501-unit marker for both args and result independently");

    let ml_sec = section("[tool call: read id=c_ml]", Some("[tool call: read id=c_uni]"));
    assert!(ml_sec.contains(multiline), "line breaks and indentation preserved verbatim: {ml_sec}");

    let uni_sec = section("[tool call: read id=c_uni]", Some("</conversation-history>"));
    assert!(!uni_sec.contains('\u{FFFD}'), "no split surrogate pair");
    assert!(uni_sec.contains("… [1004 chars omitted]"), "truthful UTF-16 omission count across surrogate-pair boundaries: {uni_sec}");
    assert!(uni_sec.contains(&"한".repeat(3_999)) && uni_sec.contains(&"나".repeat(1_499)));
}

#[tokio::test]
async fn tool_projection_redacts_secrets_across_cuts_pairs_parallel_calls_distinguishes_states_and_keeps_user_answers_whole() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let sender = Arc::new(Scripted::answering(vec![valid_summary("security")]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "anthropic",
        model: "opus",
        context_window: 200_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let handoff = planned_handoff(SummaryMode::Session, 200_000, 1, resolver);

    // Secrets placed right across both the 4,000 head cut and the len-1500 tail cut:
    // - Unredacted head secret spans 3986..4016; redacted `Authorization: [redacted]` lands at 3971..3996.
    // - Unredacted tail secret has `api_key=` at -1512..-1504 and value across -1504..-1481; redacted
    //   `api_key=[redacted]` lands at -1499..-1481 (slicing before redaction would split key from value and leak).
    let secret_result = format!(
        "{} Authorization: Bearer TOPSECRET_HEAD_SPAN_999\n{} api_key=TOPSECRET_TAIL_SPAN_888\n{}",
        "p".repeat(3_970),
        "m".repeat(3_500),
        "q".repeat(1_480),
    );
    // Serialized `{"note":"` is 9 units; unredacted `ARG_SECRET_SPAN_777` spans 3989..4008, redacted lands at 3989..3999.
    let secret_arg = format!("{} token=ARG_SECRET_SPAN_777\n{}", "a".repeat(3_973), "b".repeat(3_000));
    let long_user_answer = format!("    Line 1 of user spec\n{}\n    Final user constraint", "detail line\n".repeat(700));

    let messages = vec![
        AgentMessage::user("parallel check"),
        AgentMessage::assistant(
            String::new(),
            vec![
                call("p_ok", "read", json!({ "note": secret_arg, "path": "alpha.rs" })),
                call("p_missing", "read", json!({ "path": "missing.rs" })),
                call("p_empty", "grep", json!({ "pattern": "none" })),
                call("p_fail", "shell", json!({ "command": "check" })),
                call("p_ask", "ask_user", json!({ "question": "Give requirements" })),
                call("p_handoff", "handoff_user", json!({ "question": "Confirm" })),
            ],
        ),
        // Intentionally supply results out of order and omit p_missing completely.
        AgentMessage::tool_text("p_fail", &secret_result, ToolKind::Error),
        AgentMessage::tool_text("p_empty", "   \n\t  ", ToolKind::Normal),
        AgentMessage::tool_text("p_ok", "alpha body", ToolKind::Normal),
        AgentMessage::tool_text("p_ask", &long_user_answer, ToolKind::Normal),
        AgentMessage::tool_text("p_handoff", &long_user_answer, ToolKind::Normal),
    ];

    handoff.summarize(&messages, 50_000).await.expect("summarizes");
    let prompt = &sender.prompts()[0];

    for leaked in ["TOPSECRET_HEAD_SPAN_999", "TOPSECRET_TAIL_SPAN_888", "ARG_SECRET_SPAN_777", "TOPSECRET", "ARG_SECRET"] {
        assert!(!prompt.contains(leaked), "secret fragment leaked across cut: {leaked}");
    }
    assert!(prompt.contains("Authorization: [redacted]"), "head-cut secret redacted before slicing");
    assert!(prompt.contains("api_key=[redacted]"), "tail-cut secret redacted before slicing");
    assert!(prompt.contains("token=[redacted]"), "arg-cut secret redacted before slicing");
    assert!(prompt.contains("\"path\":\"alpha.rs\""), "tail of serialized args preserved");

    // Parallel calls paired in call order with distinct missing / empty / failed / normal labels.
    let pos = |needle: &str| prompt.find(needle).unwrap_or_else(|| panic!("{needle} missing in prompt"));
    assert!(pos("[tool call: read id=p_ok]") < pos("[tool result: read id=p_ok]"));
    assert!(pos("[tool result: read id=p_ok]") < pos("[tool call: read id=p_missing]"));
    assert!(pos("[tool call: read id=p_missing]") < pos("[tool result (missing): read id=p_missing]\n(no result)"));
    assert!(pos("[tool call: grep id=p_empty]") < pos("[tool result (empty): grep id=p_empty]\n(empty result)"));
    assert!(pos("[tool call: shell id=p_fail]") < pos("[tool result (failed): shell id=p_fail]"));

    // ask_user and handoff_user answers kept whole (> 8,000 units, no omission marker, indentation preserved).
    let ask_start = pos("[tool call: ask_user id=p_ask]");
    let handoff_start = pos("[tool call: handoff_user id=p_handoff]");
    let ask_sec = &prompt[ask_start..handoff_start];
    let handoff_sec = &prompt[handoff_start..];
    assert!(ask_sec.contains(&long_user_answer) && !ask_sec.contains("chars omitted"), "ask_user answer uncropped");
    assert!(handoff_sec.contains(&long_user_answer) && !handoff_sec.contains("chars omitted"), "handoff_user answer uncropped");
}

#[tokio::test]
async fn isolated_summary_respects_each_input_bound_alone_and_uses_summary_routes_smaller_window() {
    use mixdog_agent::compact::summary::SUMMARY_INPUT_MAX_UTF16_UNITS;
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SUMMARY_OUTPUT_TOKENS;
    use mixdog_agent::compact::summary_run::SummaryMode;
    use mixdog_js::utf16_len;

    // A. 160,000 UTF-16 unit bound alone (route has huge 2,000,000-token window).
    {
        let sender = Arc::new(Scripted::answering((0..10).map(|i| valid_summary(&format!("b{i}"))).collect()));
        let resolver = Arc::new(MapResolver(vec![RouteSpec {
            step: RouteStep::Session,
            provider: "anthropic",
            model: "huge",
            context_window: 2_000_000,
            calibration: 1.0,
            sender: sender.clone(),
        }]));
        let handoff = planned_handoff(SummaryMode::Session, 2_000_000, 1, resolver);
        let mut messages = vec![AgentMessage::user("summarize all 32 files")];
        for i in 0..32 {
            let id = format!("f{i:02}");
            let body = format!("REC-{i:02} {}", "word ".repeat(1_150));
            messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "path": format!("{id}.rs") }))]));
            messages.push(AgentMessage::tool_text(&id, &body, ToolKind::Normal));
        }
        let (_, got) = handoff.summarize(&messages, 500_000).await.expect("batches under 160k bound");
        let prompts = sender.prompts();
        assert!(prompts.len() >= 2, "must batch past 160,000 UTF-16 units: {}", prompts.len());
        assert_eq!(got.calls as usize, prompts.len());
        for (idx, prompt) in prompts.iter().enumerate() {
            let composed = utf16_len(COMPACTION_SYSTEM_PROMPT) + utf16_len(prompt);
            assert!(composed <= SUMMARY_INPUT_MAX_UTF16_UNITS, "batch {idx} exceeded 160k: {composed}");
            assert_eq!(prompt.contains("<active-request>"), idx == 0, "active request only in batch 0 (batch {idx})");
        }
        // Every record arrives in chronological order, none omitted.
        let mut last_batch = 0usize;
        for i in 0..32 {
            let needle = format!("REC-{i:02} ");
            let hits: Vec<usize> = prompts.iter().enumerate().filter(|(_, p)| p.contains(&needle)).map(|(b, _)| b).collect();
            assert_eq!(hits.len(), 1, "{needle} in batches {hits:?}");
            assert!(hits[0] >= last_batch, "{needle} out of order");
            last_batch = hits[0];
        }
    }

    // B. Calibrated route token bound alone: summary route (12,000 window, cal 1.25) is MUCH smaller than source (200,000).
    {
        fresh!(meter, _ctx, &NoAttachments);
        let sender = Arc::new(Scripted::answering((0..16).map(|i| valid_summary(&format!("s{i}"))).collect()));
        let route_window = 12_000u64;
        let calibration = 1.25f64;
        let output_reserve = SUMMARY_OUTPUT_TOKENS.min(256.max((route_window as f64 * 0.15).floor() as u64));
        let input_budget = ((route_window - output_reserve) as f64 / calibration).floor() as u64;
        let expected_call_budget = ((input_budget as f64) * 0.85).floor() as u64;

        let resolver = Arc::new(MapResolver(vec![RouteSpec {
            step: RouteStep::Maintainer,
            provider: "p",
            model: "small-maintainer",
            context_window: route_window,
            calibration,
            sender: sender.clone(),
        }]));
        let handoff = planned_handoff(SummaryMode::Maintainer, 200_000, 1, resolver);
        let mut messages = vec![AgentMessage::user("audit small route")];
        for i in 0..10 {
            let id = format!("k{i:02}");
            let body = format!("SMALL-{i:02} {}", "tokenword ".repeat(480));
            messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "path": format!("{id}.rs") }))]));
            messages.push(AgentMessage::tool_text(&id, &body, ToolKind::Normal));
        }
        let (step, _) = handoff.summarize(&messages, 100_000).await.expect("batches for smaller route window");
        assert_eq!(step, RouteStep::Maintainer);
        let prompts = sender.prompts();
        assert!(prompts.len() >= 2, "must batch under smaller summary route window: {}", prompts.len());
        let mut sys = AgentMessage::user(COMPACTION_SYSTEM_PROMPT);
        sys.message.role = Role::System;
        for (idx, prompt) in prompts.iter().enumerate() {
            let tokens = meter.messages(&[sys.clone(), AgentMessage::user(prompt.clone())]);
            assert!(tokens <= expected_call_budget, "batch {idx} tokens {tokens} > route call budget {expected_call_budget}");
            assert!(utf16_len(COMPACTION_SYSTEM_PROMPT) + utf16_len(prompt) < SUMMARY_INPUT_MAX_UTF16_UNITS, "token bound alone triggered");
        }
        let mut last_batch = 0usize;
        for i in 0..10 {
            let needle = format!("SMALL-{i:02} ");
            let hits: Vec<usize> = prompts.iter().enumerate().filter(|(_, p)| p.contains(&needle)).map(|(b, _)| b).collect();
            assert_eq!(hits.len(), 1, "{needle} in batches {hits:?}");
            assert!(hits[0] >= last_batch, "{needle} out of order");
            last_batch = hits[0];
        }
    }
}

#[tokio::test]
async fn a_single_oversized_record_spans_batches_with_continuation_labels_and_drops_nothing() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let sender = Arc::new(Scripted::answering((0..10).map(|i| valid_summary(&format!("part{i}"))).collect()));
    // 5,000-token window (~3,600 call budget tokens) cannot fit a 16,000-unit uncropped ask_user answer in one call.
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "p",
        model: "tight",
        context_window: 5_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let handoff = planned_handoff(SummaryMode::Session, 200_000, 1, resolver);
    let long_answer = format!(
        "BEGIN_SPEC\n{}\nMIDDLE_SPEC\n{}\nEND_SPEC",
        "requirement line alpha beta gamma delta\n".repeat(200),
        "requirement line epsilon zeta eta theta\n".repeat(200),
    );
    let messages = vec![
        AgentMessage::user("follow the spec"),
        AgentMessage::assistant(String::new(), vec![call("u1", "ask_user", json!({ "question": "full spec?" }))]),
        AgentMessage::tool_text("u1", &long_answer, ToolKind::Normal),
    ];

    handoff.summarize(&messages, 100_000).await.expect("splits oversized record across batches");
    let prompts = sender.prompts();
    assert!(prompts.len() >= 2, "must span batches: {}", prompts.len());
    assert!(prompts[0].contains("[tool call: ask_user id=u1]") && prompts[0].contains("[continued in next batch]"));
    assert!(prompts[0].contains("<active-request>"));
    for prompt in prompts.iter().skip(1) {
        assert!(prompt.contains("[continuation of tool call: ask_user id=u1]"), "continuation label missing: {prompt}");
        assert!(!prompt.contains("<active-request>"), "orientation only in batch 0");
    }
    let find_batch = |needle: &str| prompts.iter().position(|p| p.contains(needle)).unwrap_or_else(|| panic!("{needle} missing"));
    assert!(find_batch("BEGIN_SPEC") <= find_batch("MIDDLE_SPEC"));
    assert!(find_batch("MIDDLE_SPEC") <= find_batch("END_SPEC"));
}

#[tokio::test]
async fn unfittable_route_and_provider_overflow_fail_that_route_and_fit_afresh_on_next_distinct_route() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    // A. Unfittable tiny route + duplicate Lighter route skipped (no identical retry) -> Session fits afresh.
    {
        let tiny_sender = Arc::new(Scripted::answering(vec![valid_summary("never")]));
        let session_sender = Arc::new(Scripted::answering(vec![valid_summary("session-ok")]));
        let resolver = Arc::new(MapResolver(vec![
            RouteSpec { step: RouteStep::Maintainer, provider: "p", model: "tiny", context_window: 500, calibration: 1.0, sender: tiny_sender.clone() },
            RouteSpec { step: RouteStep::Lighter, provider: "p", model: "tiny", context_window: 500, calibration: 1.0, sender: tiny_sender.clone() },
            RouteSpec { step: RouteStep::Session, provider: "p", model: "big", context_window: 200_000, calibration: 1.0, sender: session_sender.clone() },
        ]));
        let handoff = planned_handoff(SummaryMode::Smart, 200_000, 1, resolver);
        let messages = vec![
            AgentMessage::user("analyze"),
            AgentMessage::assistant(String::new(), vec![call("c1", "read", json!({ "path": "a.rs" }))]),
            AgentMessage::tool_text("c1", &"fact ".repeat(400), ToolKind::Normal),
        ];
        let (step, got) = handoff.summarize(&messages, 100_000).await.expect("falls to session");
        assert_eq!((step, got.model.as_str(), got.summary), (RouteStep::Session, "big", valid_summary("session-ok")));
        assert!(tiny_sender.prompts().is_empty(), "unfittable route sends nothing and is not retried");
        assert_eq!(session_sender.prompts().len(), 1);
    }

    // B. Provider-reported overflow on batch 2 of Maintainer -> no retry on Maintainer, no partial batch committed, Session starts afresh.
    {
        let maintainer_sender = Arc::new(OutcomeSender::with_outcomes(vec![
            Ok(SummaryResponse {
                text: valid_summary("partial-batch-0"),
                tool_call: false,
                stop: Some(StopReason::EndTurn),
                usage: None,
                input_excludes_cache: false,
            }),
            Err(SummaryFailure::Overflow("context_length_exceeded".into())),
        ]));
        let session_sender = Arc::new(Scripted::answering(vec![valid_summary("fresh-on-session")]));
        let resolver = Arc::new(MapResolver(vec![
            RouteSpec {
                step: RouteStep::Maintainer,
                provider: "p",
                model: "small",
                context_window: 8_000,
                calibration: 1.0,
                sender: maintainer_sender.clone(),
            },
            RouteSpec { step: RouteStep::Session, provider: "p", model: "big", context_window: 200_000, calibration: 1.0, sender: session_sender.clone() },
        ]));
        let handoff = planned_handoff(SummaryMode::Maintainer, 200_000, 1, resolver);
        let mut messages = vec![AgentMessage::user("check overflow recovery")];
        for i in 0..8 {
            let id = format!("o{i}");
            messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "path": format!("{id}.rs") }))]));
            messages.push(AgentMessage::tool_text(&id, &format!("OVF-{i} {}", "word ".repeat(600)), ToolKind::Normal));
        }
        let (step, got) = handoff.summarize(&messages, 100_000).await.expect("session recovers from maintainer overflow");
        assert_eq!((step, got.summary), (RouteStep::Session, valid_summary("fresh-on-session")));
        assert_eq!(maintainer_sender.prompts().len(), 2, "batch 0 succeeded, batch 1 overflowed, no retry on maintainer");
        let session_prompts = session_sender.prompts();
        assert_eq!(session_prompts.len(), 1, "session fits everything afresh in one call");
        assert!(!session_prompts[0].contains("partial-batch-0"), "partial batch from failed route is never committed or carried");
        assert!(session_prompts[0].contains("<active-request>") && session_prompts[0].contains("OVF-0 ") && session_prompts[0].contains("OVF-7 "));
    }
}

#[tokio::test]
async fn refused_empty_and_length_truncated_answers_fall_to_the_next_route_while_cancellation_stops_immediately() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let messages = vec![
        AgentMessage::user("summarize work"),
        AgentMessage::assistant(String::new(), vec![call("c1", "read", json!({ "path": "a.rs" }))]),
        AgentMessage::tool_text("c1", "finding body", ToolKind::Normal),
    ];

    // Refused (Maintainer) -> Length-truncated (Lighter) -> Valid (Session).
    {
        let refused = Arc::new(Scripted {
            responses: vec![valid_summary("refused")],
            sent: Mutex::new(Vec::new()),
            stop: Some(StopReason::Other("content_filter".into())),
            tool_call: false,
        });
        let truncated =
            Arc::new(Scripted { responses: vec!["partial summary".into()], sent: Mutex::new(Vec::new()), stop: Some(StopReason::MaxTokens), tool_call: false });
        let good = Arc::new(Scripted::answering(vec![valid_summary("session-won")]));
        let resolver = Arc::new(MapResolver(vec![
            RouteSpec { step: RouteStep::Maintainer, provider: "p", model: "m1", context_window: 200_000, calibration: 1.0, sender: refused.clone() },
            RouteSpec { step: RouteStep::Lighter, provider: "p", model: "m2", context_window: 200_000, calibration: 1.0, sender: truncated.clone() },
            RouteSpec { step: RouteStep::Session, provider: "p", model: "m3", context_window: 200_000, calibration: 1.0, sender: good.clone() },
        ]));
        let handoff = planned_handoff(SummaryMode::Smart, 200_000, 1, resolver);
        let (step, got) = handoff.summarize(&messages, 100_000).await.expect("falls to session");
        assert_eq!((step, got.model.as_str(), got.summary), (RouteStep::Session, "m3", valid_summary("session-won")));
        assert_eq!((refused.prompts().len(), truncated.prompts().len(), good.prompts().len()), (1, 1, 1));
    }

    // Empty output (Maintainer) -> Valid (Session).
    {
        let empty = Arc::new(Scripted::answering(vec![String::new()]));
        let good = Arc::new(Scripted::answering(vec![valid_summary("after-empty")]));
        let resolver = Arc::new(MapResolver(vec![
            RouteSpec { step: RouteStep::Maintainer, provider: "p", model: "m1", context_window: 200_000, calibration: 1.0, sender: empty.clone() },
            RouteSpec { step: RouteStep::Session, provider: "p", model: "m2", context_window: 200_000, calibration: 1.0, sender: good.clone() },
        ]));
        let handoff = planned_handoff(SummaryMode::Maintainer, 200_000, 1, resolver);
        let (step, got) = handoff.summarize(&messages, 100_000).await.expect("falls past empty");
        assert_eq!((step, got.summary), (RouteStep::Session, valid_summary("after-empty")));
        assert_eq!((empty.prompts().len(), good.prompts().len()), (1, 1));
    }

    // Cancellation on Maintainer aborts immediately without trying Session.
    {
        let cancelled = Arc::new(Cancelled);
        let never = Arc::new(Scripted::answering(vec![valid_summary("should-not-run")]));
        let resolver = Arc::new(MapResolver(vec![
            RouteSpec { step: RouteStep::Maintainer, provider: "p", model: "m1", context_window: 200_000, calibration: 1.0, sender: cancelled },
            RouteSpec { step: RouteStep::Session, provider: "p", model: "m2", context_window: 200_000, calibration: 1.0, sender: never.clone() },
        ]));
        let handoff = planned_handoff(SummaryMode::Maintainer, 200_000, 1, resolver);
        let err = handoff.summarize(&messages, 100_000).await.err().expect("aborted");
        assert!(matches!(err, CompactError::Aborted), "{err:?}");
        assert!(never.prompts().is_empty(), "cancellation never falls to next route");
    }
}

#[tokio::test]
async fn incremental_summary_update_preserves_still_true_finding_and_replaces_corrected_finding() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let first_summary = "## Goal\n- Verify timeout and retry defaults\n\n## Constraints & Preferences\n- (none)\n\n## Progress\n### Done\n- Inspected config and retry\n\n### In Progress\n- (none)\n\n### Blocked\n- (none)\n\n## Key Decisions\n- (none)\n\n## Next Steps\n- Confirm retry override\n\n## Critical Context\n- `src/config.rs` / DEFAULT_TIMEOUT — confirmed 30s default timeout\n- `src/retry.rs` / MAX_RETRIES — initial read showed 3 retries\n\n## Relevant Files\n- src/config.rs: timeout default\n- src/retry.rs: retry limit";
    let second_summary = "## Goal\n- Verify timeout and retry defaults\n\n## Constraints & Preferences\n- (none)\n\n## Progress\n### Done\n- Inspected config and retry override\n\n### In Progress\n- (none)\n\n### Blocked\n- (none)\n\n## Key Decisions\n- (none)\n\n## Next Steps\n- (none)\n\n## Critical Context\n- `src/config.rs` / DEFAULT_TIMEOUT — confirmed 30s default timeout\n- `src/retry.rs` / effective_retries — corrected: production override raises limit to 5 retries\n\n## Relevant Files\n- src/config.rs: timeout default\n- src/retry.rs: retry override";

    let sender = Arc::new(Scripted::answering(vec![first_summary.to_owned(), second_summary.to_owned()]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "anthropic",
        model: "opus",
        context_window: 200_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let compactor = planned_compactor(SummaryMode::Session, 200_000, 1, resolver);
    let task = "Verify timeout and retry defaults";

    // Pass 1: initial findings established.
    let turn1 = vec![
        system("rules"),
        AgentMessage::user(task),
        AgentMessage::assistant(
            String::new(),
            vec![call("r1", "read", json!({ "path": "src/config.rs" })), call("r2", "read", json!({ "path": "src/retry.rs" }))],
        ),
        AgentMessage::tool_text("r1", "pub const DEFAULT_TIMEOUT: u64 = 30;", ToolKind::Normal),
        AgentMessage::tool_text("r2", "pub const MAX_RETRIES: u32 = 3;", ToolKind::Normal),
    ];
    let pass1 = compactor.compact(request(&turn1, false)).await.expect("pass 1");

    // Pass 2: a later read corrects MAX_RETRIES while DEFAULT_TIMEOUT remains true.
    let mut turn2 = pass1.messages.clone();
    turn2.push(AgentMessage::assistant(String::new(), vec![call("r3", "read", json!({ "path": "src/retry.rs", "offset": 40 }))]));
    turn2.push(AgentMessage::tool_text("r3", "pub fn effective_retries() -> u32 { 5 } // overrides MAX_RETRIES=3", ToolKind::Normal));
    let pass2 = compactor.compact(request(&turn2, false)).await.expect("pass 2");

    let prompts = sender.prompts();
    assert_eq!(prompts.len(), 2);
    assert!(!prompts[0].contains("<previous-summary>"));
    assert!(prompts[1].contains("<previous-summary>"), "pass 2 incrementally updates pass 1 summary");
    assert!(prompts[1].contains("confirmed 30s default timeout"), "still-true finding carried into update prompt");
    assert!(prompts[1].contains("initial read showed 3 retries"), "prior finding visible to replace");
    assert!(prompts[1].contains("effective_retries() -> u32 { 5 }"), "correcting tool result reaches writer");
    assert!(prompts[1].contains("<active-request>") && prompts[1].contains(task));

    let summaries: Vec<&AgentMessage> = pass2.messages.iter().filter(|m| m.source == Some(Source::CompactSummary)).collect();
    assert_eq!(summaries.len(), 1, "only one summary message kept after incremental update");
    let final_summary = summaries[0].text();
    assert!(final_summary.contains("confirmed 30s default timeout"), "still-true finding survives");
    assert!(final_summary.contains("raises limit to 5 retries"), "corrected finding replaces stale one");
    assert!(!final_summary.contains("initial read showed 3 retries"), "stale finding removed");
}

#[tokio::test]
async fn shape_based_secrets_in_arguments_and_results_past_offset_300_are_redacted_before_slicing() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let sender = Arc::new(Scripted::answering(vec![valid_summary("redacted-shapes")]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "openai",
        model: "gpt-summary",
        context_window: 200_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let handoff = planned_handoff(SummaryMode::Session, 200_000, 1, resolver);

    let pem_closed =
        "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA_PEM_SECRET_BODY_LINE_1\nMIIEowIBAAKCAQEA_PEM_SECRET_BODY_LINE_2\n-----END RSA PRIVATE KEY-----";
    let pem_unclosed = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjE_UNCLOSED_SSH_BODY_1\nQyNTUxOQAAACB_UNCLOSED_SSH_BODY_2";
    let result_body = format!(
        "{}\n{pem_closed}\nconn=postgres://svc_admin:PG_PASS_999@db.internal:5432/prod\ncache=redis://:REDIS_PW_888@cache.internal:6379\nopenai=sk-proj-OPENAI_SECRET_TOKEN_777\nanthropic=sk-ant-api03-ANTHROPIC_SECRET_666\ngithub=ghp_GITHUBSECRETTOKEN1234567890\npat=github_pat_PATSECRET1234567890abcdef\nslack=xoxb-1234567890-SLACKSECRET\naws=AKIAIOSFODNN7EXAMPLE\ngoogle=AIzaSyDaGmWKa4JsXZ-HjGw7ISLn_3namBGqeTA\njwt=eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1c2VyMTIzIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c\nheader=Basic dXNlcjpwYXNz\nkeep_ssh=ssh://git@github.com/org/repo.git\nkeep_prose=Basic authentication and auth::refresh and task-notification\n{}\n{pem_unclosed}",
        "pad_line_before_offset_300\n".repeat(20),
        "middle_pad\n".repeat(300),
    );
    let arg_body = format!("{} postgres://u:ARG_DB_PASS@host/db sk-live-ARG_SK_TOKEN_123456 ghp_ARG_GHP_TOKEN_1234567890", "x".repeat(400));

    let messages = vec![
        AgentMessage::user("inspect secrets"),
        AgentMessage::assistant(String::new(), vec![call("s1", "read", json!({ "path": "id_rsa", "note": arg_body }))]),
        AgentMessage::tool_text("s1", &result_body, ToolKind::Normal),
    ];

    handoff.summarize(&messages, 100_000).await.expect("summarizes");
    let prompt = &sender.prompts()[0];

    for leaked in [
        "PEM_SECRET_BODY",
        "UNCLOSED_SSH_BODY",
        "PG_PASS_999",
        "REDIS_PW_888",
        "OPENAI_SECRET_TOKEN_777",
        "ANTHROPIC_SECRET_666",
        "GITHUBSECRETTOKEN1234567890",
        "PATSECRET1234567890",
        "SLACKSECRET",
        "AKIAIOSFODNN7EXAMPLE",
        "AIzaSyDaGmWKa4JsXZ",
        "SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV",
        "dXNlcjpwYXNz",
        "ARG_DB_PASS",
        "ARG_SK_TOKEN_123456",
        "ARG_GHP_TOKEN_1234567890",
    ] {
        assert!(!prompt.contains(leaked), "shape-based secret leaked to summarizer: {leaked}");
    }
    assert!(prompt.contains("postgres://[redacted]@db.internal:5432/prod"));
    assert!(prompt.contains("redis://[redacted]@cache.internal:6379"));
    assert!(prompt.contains("ssh://git@github.com/org/repo.git"), "user-only ssh URL preserved");
    assert!(prompt.contains("Basic authentication and auth::refresh and task-notification"), "benign prose and :: paths preserved");
}

struct DelayedSender {
    delays_ms: Vec<u64>,
    responses: Mutex<std::collections::VecDeque<SummaryResponse>>,
    sent: Mutex<Vec<String>>,
}

impl DelayedSender {
    fn new(delays_ms: Vec<u64>, responses: Vec<SummaryResponse>) -> Self {
        Self { delays_ms, responses: Mutex::new(responses.into()), sent: Mutex::new(Vec::new()) }
    }

    fn prompts(&self) -> Vec<String> {
        self.sent.lock().unwrap().clone()
    }
}

#[async_trait]
impl SummarySender for DelayedSender {
    async fn send(&self, _: &str, prompt: &str, _: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
        let idx = {
            let mut sent = self.sent.lock().unwrap();
            let i = sent.len();
            sent.push(prompt.to_owned());
            i
        };
        let delay = self.delays_ms.get(idx).copied().unwrap_or(0);
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }
        Ok(self.responses.lock().unwrap().pop_front().unwrap_or_else(|| SummaryResponse {
            text: valid_summary("delayed"),
            tool_call: false,
            stop: Some(StopReason::EndTurn),
            usage: Some(Usage { input_tokens: 20, output_tokens: 5, ..Usage::default() }),
            input_excludes_cache: false,
        }))
    }
}

#[tokio::test(start_paused = true)]
async fn per_call_timeout_allows_multi_batch_runs_and_falls_to_next_route_on_call_expiry() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let mut messages = vec![AgentMessage::user("multi-batch timeout check")];
    for i in 0..16 {
        let id = format!("t{i}");
        messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "path": format!("{id}.rs") }))]));
        messages.push(AgentMessage::tool_text(&id, &format!("BATCH_FACT_{i} {}", "word ".repeat(600)), ToolKind::Normal));
    }

    // A. Each batch takes 60ms under a 100ms per-call timeout (total >= 180ms > 100ms): succeeds.
    {
        let sender = Arc::new(DelayedSender::new(vec![60; 10], Vec::new()));
        let resolver = Arc::new(MapResolver(vec![RouteSpec {
            step: RouteStep::Session,
            provider: "p",
            model: "small",
            context_window: 8_000,
            calibration: 1.0,
            sender: sender.clone(),
        }]));
        let mut handoff = planned_handoff(SummaryMode::Session, 200_000, 1, resolver);
        handoff.config.timeout_ms = Some(100);
        let (_, got) = handoff.summarize(&messages, 100_000).await.expect("per-call timeout allows multi-batch run");
        assert!(got.calls >= 3, "expected at least 3 batches so total time exceeds 100ms: calls={}", got.calls);
    }

    // B. Maintainer batch 0 completes in 20ms (with usage) and batch 1 stalls 200ms > 100ms:
    //    expires as NextRoute, commits no partial batch, falls to Session, and preserves batch 0 usage.
    {
        let maint = Arc::new(DelayedSender::new(
            vec![20, 200],
            vec![SummaryResponse {
                text: valid_summary("partial-before-timeout"),
                tool_call: false,
                stop: Some(StopReason::EndTurn),
                usage: Some(Usage { input_tokens: 77, output_tokens: 11, ..Usage::default() }),
                input_excludes_cache: false,
            }],
        ));
        let session = Arc::new(DelayedSender::new(
            vec![20],
            vec![SummaryResponse {
                text: valid_summary("session-after-timeout"),
                tool_call: false,
                stop: Some(StopReason::EndTurn),
                usage: Some(Usage { input_tokens: 40, output_tokens: 9, ..Usage::default() }),
                input_excludes_cache: false,
            }],
        ));
        let resolver = Arc::new(MapResolver(vec![
            RouteSpec { step: RouteStep::Maintainer, provider: "p", model: "slow", context_window: 8_000, calibration: 1.0, sender: maint.clone() },
            RouteSpec { step: RouteStep::Session, provider: "p", model: "big", context_window: 200_000, calibration: 1.0, sender: session.clone() },
        ]));
        let mut handoff = planned_handoff(SummaryMode::Maintainer, 200_000, 1, resolver);
        handoff.config.timeout_ms = Some(100);
        let (step, got) = handoff.summarize(&messages, 100_000).await.expect("falls to session after timeout");
        assert_eq!((step, got.summary), (RouteStep::Session, valid_summary("session-after-timeout")));
        assert_eq!(maint.prompts().len(), 2, "batch 0 finished, batch 1 timed out");
        assert_eq!(session.prompts().len(), 1);
        assert!(!session.prompts()[0].contains("partial-before-timeout"), "no partial batch committed");
        let usage = got.usage.expect("usage");
        assert_eq!((usage.input_tokens, usage.output_tokens), (77 + 40, 11 + 9), "batch 0 usage before timeout counted");
    }
}

#[tokio::test]
async fn usage_from_rejected_routes_and_fallen_back_forks_is_accumulated_into_generated_usage() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    // Smart mode: warm fork (empty, cache-excluding: in=100, out=7, cache_read=900)
    // -> Maintainer batch 0 ok (in=50, out=10, cache_read=5) + batch 1 MaxTokens rejected (in=60, out=20)
    // -> Lighter empty rejected (in=30, out=4)
    // -> Session succeeds (in=80, out=15, cache_read=2, input_excludes_cache=false).
    {
        fresh!(_meter, ctx, &NoAttachments);
        let mut messages = vec![AgentMessage::user("count all spent tokens")];
        for i in 0..10 {
            let id = format!("u{i}");
            messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "path": format!("{id}.rs") }))]));
            messages.push(AgentMessage::tool_text(&id, &format!("USAGE-{i} {}", "word ".repeat(600)), ToolKind::Normal));
        }
        let maint = Arc::new(OutcomeSender::with_outcomes(vec![
            Ok(SummaryResponse {
                text: valid_summary("maint-batch-0"),
                tool_call: false,
                stop: Some(StopReason::EndTurn),
                usage: Some(Usage { input_tokens: 50, output_tokens: 10, cache_read_tokens: 5, ..Usage::default() }),
                input_excludes_cache: false,
            }),
            Ok(SummaryResponse {
                text: "truncated batch 1".into(),
                tool_call: false,
                stop: Some(StopReason::MaxTokens),
                usage: Some(Usage { input_tokens: 60, output_tokens: 20, ..Usage::default() }),
                input_excludes_cache: false,
            }),
        ]));
        let lighter = Arc::new(OutcomeSender::with_outcomes(vec![Ok(SummaryResponse {
            text: String::new(),
            tool_call: false,
            stop: Some(StopReason::EndTurn),
            usage: Some(Usage { input_tokens: 30, output_tokens: 4, ..Usage::default() }),
            input_excludes_cache: false,
        })]));
        let session = Arc::new(OutcomeSender::with_outcomes(vec![Ok(SummaryResponse {
            text: valid_summary("session-final"),
            tool_call: false,
            stop: Some(StopReason::EndTurn),
            usage: Some(Usage { input_tokens: 80, output_tokens: 15, cache_read_tokens: 2, ..Usage::default() }),
            input_excludes_cache: false,
        })]));
        let resolver = MapResolver(vec![
            RouteSpec { step: RouteStep::Maintainer, provider: "p", model: "m-maint", context_window: 8_000, calibration: 1.0, sender: maint },
            RouteSpec { step: RouteStep::Lighter, provider: "p", model: "m-light", context_window: 200_000, calibration: 1.0, sender: lighter },
            RouteSpec { step: RouteStep::Session, provider: "p", model: "m", context_window: 200_000, calibration: 1.0, sender: session },
        ]);
        let cx = summary_run::SummarizeContext {
            fresh: &ctx,
            fork: &CacheExcludingFork,
            resolver: &resolver,
            reserve_tokens: 0,
            compact_budget_tokens: 100_000,
            hard_budget_tokens: 100_000,
            context_window: 200_000,
            conversation_input: &messages,
            active_request: None,
            timeout_ms: None,
        };
        let (step, got) = summary_run::summarize_on_plan(&cx, &summary_run::plan(SummaryMode::Smart, true)).await.expect("session succeeds");
        assert_eq!(step, RouteStep::Session);
        assert!(!got.input_excludes_cache);
        let usage = got.usage.expect("accumulated usage");
        // CacheExcludingFork restated into input_excludes_cache=false: input = 100 + 900 = 1000.
        assert_eq!(usage.input_tokens, 1000 + 50 + 60 + 30 + 80);
        assert_eq!(usage.output_tokens, 7 + 10 + 20 + 4 + 15);
        assert_eq!(usage.cache_read_tokens, 900 + 5 + 2);
    }

    // Maintainer mode with warm cache: Maintainer rejected with usage -> Session warm fork succeeds -> usage summed.
    {
        fresh!(_meter, ctx, &NoAttachments);
        let messages = dialogue();
        let maint = Arc::new(OutcomeSender::with_outcomes(vec![Ok(SummaryResponse {
            text: "cut".into(),
            tool_call: false,
            stop: Some(StopReason::MaxTokens),
            usage: Some(Usage { input_tokens: 45, output_tokens: 8, ..Usage::default() }),
            input_excludes_cache: false,
        })]));
        let session = Arc::new(Scripted::answering(vec![valid_summary("unused-isolated")]));
        let resolver = MapResolver(vec![
            RouteSpec { step: RouteStep::Maintainer, provider: "p", model: "m-maint", context_window: 200_000, calibration: 1.0, sender: maint },
            RouteSpec { step: RouteStep::Session, provider: "p", model: "m", context_window: 200_000, calibration: 1.0, sender: session },
        ]);
        let fork = WarmFork { text: valid_summary("warm-fork-won"), stop: StopReason::EndTurn };
        let cx = summary_run::SummarizeContext {
            fresh: &ctx,
            fork: &fork,
            resolver: &resolver,
            reserve_tokens: 0,
            compact_budget_tokens: 100_000,
            hard_budget_tokens: 100_000,
            context_window: 200_000,
            conversation_input: &messages,
            active_request: None,
            timeout_ms: None,
        };
        let (step, got) = summary_run::summarize_on_plan(&cx, &summary_run::plan(SummaryMode::Maintainer, true)).await.expect("warm fork recovers");
        assert_eq!((step, got.mode), (RouteStep::Session, "shared-prefix"));
        let usage = got.usage.expect("usage includes rejected maintainer");
        assert_eq!((usage.input_tokens, usage.output_tokens), (100 + 45, 7 + 8));
    }
}

#[tokio::test]
async fn unknown_route_window_succeeds_for_session_and_custom_routes_without_borrowing_session_window_for_other_routes() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    // Build ~35K-token history: fits in a 200K session window in 1 call, but requires >= 2 batches on a 32K fallback window.
    let mut messages = vec![AgentMessage::user("summarize unknown-window routes")];
    for i in 0..35 {
        let id = format!("w{i}");
        messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "path": format!("{id}.rs") }))]));
        messages.push(AgentMessage::tool_text(&id, &format!("WIN-{i} {}", "tokenword ".repeat(400)), ToolKind::Normal));
    }

    // A. Session route with context_window == 0 (unlisted summary model / header missing contextWindow):
    //    uses the session's own cx.context_window (200,000) and succeeds in Session mode.
    {
        let sender = Arc::new(Scripted::answering(vec![valid_summary("session-unknown-window")]));
        let resolver = Arc::new(MapResolver(vec![RouteSpec {
            step: RouteStep::Session,
            provider: "custom",
            model: "unlisted-model",
            context_window: 0,
            calibration: 1.0,
            sender: sender.clone(),
        }]));
        let handoff = planned_handoff(SummaryMode::Session, 200_000, 1, resolver);
        let (step, got) = handoff.summarize(&messages, 100_000).await.expect("session route with unknown window succeeds");
        assert_eq!((step, got.summary), (RouteStep::Session, valid_summary("session-unknown-window")));
        assert_eq!(sender.prompts().len(), 1, "session route uses its own 200K window");
    }

    // B. Custom/unlisted Maintainer route with context_window == 0 on a 200K session:
    //    succeeds without Overflow, and uses a conservative fallback window rather than borrowing 200K.
    {
        let maint = Arc::new(Scripted::answering(vec![valid_summary("maint-batch-0"), valid_summary("maint-batch-1"), valid_summary("maint-batch-2")]));
        let session = Arc::new(Scripted::answering(vec![valid_summary("unused-session")]));
        let resolver = Arc::new(MapResolver(vec![
            RouteSpec { step: RouteStep::Maintainer, provider: "custom", model: "unlisted-maint", context_window: 0, calibration: 1.0, sender: maint.clone() },
            RouteSpec { step: RouteStep::Session, provider: "anthropic", model: "opus", context_window: 200_000, calibration: 1.0, sender: session.clone() },
        ]));
        let handoff = planned_handoff(SummaryMode::Maintainer, 200_000, 1, resolver);
        let (step, got) = handoff.summarize(&messages, 100_000).await.expect("custom maintainer with unknown window succeeds");
        assert_eq!(step, RouteStep::Maintainer);
        assert!(got.calls >= 2, "custom maintainer batches conservatively instead of borrowing 200K: calls={}", got.calls);
        assert!(session.prompts().is_empty());
    }
}

#[tokio::test]
async fn multi_batch_schema_repair_uses_active_request_for_goal_on_later_batches() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let active_task = "Deploy the blue-green cutover script";
    // Batch 0 returns a valid summary; batch 1 (last batch) omits `## Goal` and triggers schema repair.
    let sender = Arc::new(Scripted::answering(vec![valid_summary("batch-0"), "Found stale lockfile in deploy/cutover.sh blocking step 2.".to_owned()]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "p",
        model: "small",
        context_window: 8_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let handoff = planned_handoff(SummaryMode::Session, 200_000, 1, resolver);

    let mut messages = Vec::new();
    for i in 0..10 {
        let id = format!("g{i}");
        messages.push(AgentMessage::user(format!("older unrelated prompt {i}")));
        messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "path": format!("f{i}.rs") }))]));
        messages.push(AgentMessage::tool_text(&id, &format!("RECORD-{i} {}", "word ".repeat(550)), ToolKind::Normal));
    }
    messages.push(AgentMessage::user(active_task));

    let (_, got) = handoff.summarize(&messages, 100_000).await.expect("repaired on last batch");
    let prompts = sender.prompts();
    assert!(prompts.len() >= 2, "must be multi-batch: {}", prompts.len());
    assert!(prompts[0].contains("<active-request>") && prompts[0].contains(active_task), "batch 0 carries orientation");
    for prompt in prompts.iter().skip(1) {
        assert!(!prompt.contains("<active-request>"), "later batch prompts omit orientation");
    }
    assert!(got.repaired, "last batch answer required schema repair");
    assert!(summary_is_schema_valid(&got.summary), "{}", got.summary);
    assert!(got.summary.contains(&format!("## Goal\n- {active_task}")), "repaired Goal on last batch must come from active_request, got:\n{}", got.summary);
}
