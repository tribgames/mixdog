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
use mixdog_agent::compact::summary::build_compaction_prompt_with_budget;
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
        "## Goal\n- {tag}\n\n## Constraints & Preferences\n- (none)\n\n## User Messages\n- (none)\n\n## Progress\n### Done\n- parsed {tag}\n\n### In Progress\n- (none)\n\n### Blocked\n- (none)\n\n## Key Decisions\n- (none)\n\n## Next Steps\n- (none)\n\n## Critical Context\n- (none)\n\n## Relevant Files\n- (none)"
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
            model: None,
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
    assert_eq!(sent[0].1, build_compaction_prompt_with_budget(&dialogue(), None, None, Some(4_096)), "the whole history, in order, as the prompt");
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
async fn a_history_larger_than_the_call_budget_fails_before_anything_is_sent() {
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
    let sender = Scripted::answering(vec![valid_summary("never")]);
    let error = generate_fresh_handoff_summary(&ctx, &messages, &input(&sender, budget)).await.expect_err("does not fit");
    assert!(matches!(error, SummaryFailure::Overflow(_)), "{error:?}");
    assert!(sender.prompts().is_empty(), "a history that does not fit is not sent in pieces");
}

#[tokio::test]
async fn an_isolated_summary_request_disables_the_prompt_cache() {
    use mixdog_agent::one_shot::PromptCache;
    struct CacheRecorder {
        caches: Mutex<Vec<PromptCache>>,
    }
    #[async_trait]
    impl SummarySender for CacheRecorder {
        async fn send(&self, _: &str, _: &str, call: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
            self.caches.lock().unwrap().push(call.shape.prompt_cache);
            Ok(SummaryResponse {
                text: valid_summary("ok"),
                tool_call: false,
                stop: Some(StopReason::EndTurn),
                usage: None,
                input_excludes_cache: false,
                model: None,
            })
        }
    }

    fresh!(_meter, ctx, &NoAttachments);
    let single = CacheRecorder { caches: Mutex::new(Vec::new()) };
    let got = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&single, 0)).await.expect("summary");
    assert_eq!(got.calls, 1);
    assert_eq!(*single.caches.lock().unwrap(), [PromptCache::Off]);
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
            model: None,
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
        Some(summary_run::ForkRequest { provider_name: "p".into(), model: "m".into(), prompt_tokens: 10, shared_prefix_messages: 1, cache_strategy: None })
    }
    async fn send(&self, _: &summary_run::SummaryRoute) -> Result<SummaryResponse, SummaryFailure> {
        Ok(SummaryResponse {
            text: self.text.clone(),
            tool_call: false,
            stop: Some(self.stop.clone()),
            usage: Some(Usage { input_tokens: 100, output_tokens: 7, ..Usage::default() }),
            input_excludes_cache: false,
            model: None,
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
        spent: None,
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
        spent: None,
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

/// A warm fork of a request sent under a one-hour message cache, answered with a tool call on an adapter whose input
/// leaves the cache out: billed, with no summary.
struct ToolCallingFork;

#[async_trait]
impl summary_run::ForkSource for ToolCallingFork {
    fn warm(&self) -> bool {
        true
    }
    fn request(&self) -> Option<summary_run::ForkRequest> {
        Some(summary_run::ForkRequest {
            provider_name: "p".into(),
            model: "m".into(),
            prompt_tokens: 10,
            shared_prefix_messages: 1,
            cache_strategy: Some(json!({ "messages": "1h" })),
        })
    }
    async fn send(&self, _: &summary_run::SummaryRoute) -> Result<SummaryResponse, SummaryFailure> {
        Ok(SummaryResponse {
            text: String::new(),
            tool_call: true,
            stop: Some(StopReason::EndTurn),
            usage: Some(Usage { input_tokens: 3, output_tokens: 20, cache_read_tokens: 900, ..Usage::default() }),
            input_excludes_cache: true,
            model: Some("m-0401".into()),
        })
    }
}

/// Each billed request of a summary is entered as its own spend, under the route, kind and cache policy it was sent
/// with, whether or not a later route wrote the summary.
#[tokio::test]
async fn each_billed_summary_request_is_entered_under_its_own_route_whether_or_not_the_summary_was_written() {
    use mixdog_agent::compact::summary_run::SummaryMode;
    use mixdog_agent::env::SummarySpend;
    use mixdog_agent::env::SummarySpendLog;
    fresh!(_meter, ctx, &NoAttachments);
    let messages = dialogue();
    let shape = |spend: &SummarySpend| {
        let route = spend.route.clone().expect("the route it was sent on");
        let usage = (spend.usage.input_tokens, spend.usage.output_tokens, spend.usage.cache_read_tokens);
        (route.model, route.forked, usage, spend.input_excludes_cache, spend.cache_strategy.clone(), spend.response_model.clone())
    };
    let fork_spend = ("m".to_owned(), true, (3, 20, 900), true, Some(json!({ "messages": "1h" })), Some("m-0401".to_owned()));
    let isolated_spend = ("light".to_owned(), false, (10, 5, 1), false, Some(mixdog_agent::one_shot::no_prompt_cache_strategy()), None);

    // The fork's tool call falls back to the Maintainer, which writes the summary.
    let routes =
        TwoRoutes { own: Arc::new(Scripted::answering(vec![valid_summary("own")])), maintainer: Arc::new(Scripted::answering(vec![valid_summary("light")])) };
    let spent = SummarySpendLog::default();
    let cx = summary_run::SummarizeContext {
        fresh: &ctx,
        fork: &ToolCallingFork,
        resolver: &routes,
        reserve_tokens: 0,
        compact_budget_tokens: 100_000,
        hard_budget_tokens: 100_000,
        context_window: 200_000,
        conversation_input: &messages,
        active_request: None,
        timeout_ms: None,
        spent: Some(&spent),
    };
    let (_, got) = summary_run::summarize_on_plan(&cx, &summary_run::plan(SummaryMode::Smart, true)).await.expect("written");
    assert_eq!(spent.take().iter().map(shape).collect::<Vec<_>>(), [fork_spend.clone(), isolated_spend.clone()]);
    let usage = got.usage.expect("usage");
    assert_eq!(
        (usage.input_tokens, usage.output_tokens, usage.cache_read_tokens),
        (3 + 900 + 10, 20 + 5, 900 + 1),
        "the pass's aggregate is both requests', in the writing route's convention"
    );

    // No route writes it: what each billed request spent is still entered.
    let refusing = Scripted { responses: vec![valid_summary("light")], sent: Mutex::new(Vec::new()), stop: Some(StopReason::EndTurn), tool_call: true };
    let routes = TwoRoutes { own: Arc::new(Scripted::answering(vec![valid_summary("own")])), maintainer: Arc::new(refusing) };
    let cx = summary_run::SummarizeContext { resolver: &routes, ..cx };
    summary_run::summarize_on_plan(&cx, &summary_run::plan(SummaryMode::Smart, true)).await.expect_err("every route refused");
    assert_eq!(spent.take().iter().map(shape).collect::<Vec<_>>(), [fork_spend, isolated_spend]);
}

/// A warm fork on an adapter whose input leaves the cache out; it reads 900 cached tokens and writes no summary.
struct CacheExcludingFork;

#[async_trait]
impl summary_run::ForkSource for CacheExcludingFork {
    fn warm(&self) -> bool {
        true
    }
    fn request(&self) -> Option<summary_run::ForkRequest> {
        Some(summary_run::ForkRequest { provider_name: "p".into(), model: "m".into(), prompt_tokens: 10, shared_prefix_messages: 1, cache_strategy: None })
    }
    async fn send(&self, _: &summary_run::SummaryRoute) -> Result<SummaryResponse, SummaryFailure> {
        Ok(SummaryResponse {
            text: String::new(),
            tool_call: false,
            stop: Some(StopReason::EndTurn),
            usage: Some(Usage { input_tokens: 100, output_tokens: 7, cache_read_tokens: 900, ..Usage::default() }),
            input_excludes_cache: true,
            model: None,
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
        spent: None,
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
async fn a_warm_fork_that_answered_with_no_text_was_that_routes_request_and_no_isolated_one_follows_on_it() {
    for stop in [StopReason::EndTurn, StopReason::MaxTokens] {
        let isolated = Arc::new(Scripted::answering(vec![valid_summary("isolated")]));
        let outcome = plan_with_fork(WarmFork { text: String::new(), stop }, isolated.clone()).await;
        assert!(outcome.is_err());
        assert!(isolated.prompts().is_empty());
    }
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
    assert_eq!(sender.prompts().len(), 1, "a cut answer is not asked for again on the same route");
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
    async fn handoff(&self, _: &[AgentMessage], _: u64, _: Option<&mixdog_agent::env::SummarySpendLog>) -> Result<Handoff, CompactError> {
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
            file_restore: None,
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
        tail_reminder: None,
        spent: None,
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
                    model: None,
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
            file_restore: None,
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
            tail_reminder: None,
            spent: None,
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
async fn tool_projection_exact_boundary_truthful_omission_marker_multiline_and_unicode() {
    use mixdog_agent::compact::conversation::SUMMARY_TOOL_HEAD_CHARS;
    use mixdog_agent::compact::conversation::SUMMARY_TOOL_MAX_CHARS;
    use mixdog_agent::compact::conversation::SUMMARY_TOOL_TAIL_CHARS;
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;
    use mixdog_js::utf16_len;

    let summarize_prompt = |messages: Vec<AgentMessage>| async move {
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
        handoff.summarize(&messages, 50_000).await.expect("summarizes");
        let prompts = sender.prompts();
        assert_eq!(prompts.len(), 1, "expected a single summary request, got {}", prompts.len());
        prompts.into_iter().next().unwrap()
    };

    fn section<'a>(prompt: &'a str, marker: &str, next: Option<&str>) -> &'a str {
        let start = prompt.find(marker).unwrap_or_else(|| panic!("{marker} missing"));
        let rest = &prompt[start..];
        match next {
            Some(n) => &rest[..rest.find(n).unwrap_or_else(|| panic!("{n} missing"))],
            None => rest,
        }
    }

    // 1. Exact SUMMARY_TOOL_MAX_CHARS UTF-16 units (both result and serialized string arguments): kept whole, no marker.
    let exact_res = "a".repeat(SUMMARY_TOOL_MAX_CHARS);
    let exact_arg = "b".repeat(SUMMARY_TOOL_MAX_CHARS);
    let exact_prompt = summarize_prompt(vec![
        AgentMessage::user("check exact boundary"),
        AgentMessage::assistant(String::new(), vec![call("c_exact", "read", Value::String(exact_arg.clone()))]),
        AgentMessage::tool_text("c_exact", &exact_res, ToolKind::Normal),
    ])
    .await;
    let exact_sec = section(&exact_prompt, "[tool call: read id=c_exact]", Some("</conversation-history>"));
    assert!(exact_sec.contains(&exact_arg), "exact max-unit args kept whole");
    assert!(exact_sec.contains(&exact_res), "exact max-unit result kept whole");
    assert!(!exact_sec.contains("chars omitted"), "no omission marker at exact limit: {exact_sec}");

    // 2. SUMMARY_TOOL_MAX_CHARS + 1 UTF-16 units: head + truthful omission marker + tail.
    let over_omitted = SUMMARY_TOOL_MAX_CHARS + 1 - SUMMARY_TOOL_HEAD_CHARS - SUMMARY_TOOL_TAIL_CHARS;
    let over_res = format!(
        "HEAD_START{}MID_DROP{}TAIL_END",
        "x".repeat(SUMMARY_TOOL_HEAD_CHARS - 10),
        "m".repeat(over_omitted - 8) + &"y".repeat(SUMMARY_TOOL_TAIL_CHARS - 8)
    );
    assert_eq!(utf16_len(&over_res), SUMMARY_TOOL_MAX_CHARS + 1);
    let over_arg = format!("ARG_HEAD{}ARG_TAIL", "z".repeat(SUMMARY_TOOL_MAX_CHARS - 15));
    assert_eq!(utf16_len(&over_arg), SUMMARY_TOOL_MAX_CHARS + 1);
    let over_prompt = summarize_prompt(vec![
        AgentMessage::user("check over boundary"),
        AgentMessage::assistant(String::new(), vec![call("c_over", "read", Value::String(over_arg))]),
        AgentMessage::tool_text("c_over", &over_res, ToolKind::Normal),
    ])
    .await;
    let over_sec = section(&over_prompt, "[tool call: read id=c_over]", Some("</conversation-history>"));
    assert!(over_sec.contains("ARG_HEAD") && over_sec.contains("ARG_TAIL"), "args head and tail kept");
    assert!(over_sec.contains("HEAD_START") && over_sec.contains("TAIL_END"), "result head and tail kept");
    assert!(!over_sec.contains("MID_DROP"), "middle dropped");
    let expected_marker = format!("… [{over_omitted} chars omitted]");
    assert_eq!(over_sec.matches(&expected_marker).count(), 2, "truthful omission marker for both args and result independently");

    // 3. Multiline text with leading indentation preserved verbatim, and
    // 4. Unicode with Hangul and surrogate pairs straddling BOTH the head cut and the tail cut.
    //    (HEAD-1) '한' + '😀' + 3,000 '가' + '🚀' + (TAIL-1) '나' = HEAD + TAIL + 3,002 UTF-16 units (> MAX).
    //    head_end snaps from HEAD -> HEAD-1; tail_start snaps forward past '🚀'; omitted = 3,004.
    let multiline = "    fn preserved_indent() {\n        let nested = \"kept\";\n    }";
    let unicode_body = format!("{}😀{}🚀{}", "한".repeat(SUMMARY_TOOL_HEAD_CHARS - 1), "가".repeat(3_000), "나".repeat(SUMMARY_TOOL_TAIL_CHARS - 1));
    assert_eq!(utf16_len(&unicode_body), SUMMARY_TOOL_HEAD_CHARS + SUMMARY_TOOL_TAIL_CHARS + 3_002);
    let ml_uni_prompt = summarize_prompt(vec![
        AgentMessage::user("check multiline and unicode"),
        AgentMessage::assistant(String::new(), vec![call("c_ml", "read", json!({ "path": "indent.rs" })), call("c_uni", "read", json!({ "path": "uni.txt" }))]),
        AgentMessage::tool_text("c_ml", multiline, ToolKind::Normal),
        AgentMessage::tool_text("c_uni", &unicode_body, ToolKind::Normal),
    ])
    .await;

    let ml_sec = section(&ml_uni_prompt, "[tool call: read id=c_ml]", Some("[tool call: read id=c_uni]"));
    assert!(ml_sec.contains(multiline), "line breaks and indentation preserved verbatim: {ml_sec}");

    let uni_sec = section(&ml_uni_prompt, "[tool call: read id=c_uni]", Some("</conversation-history>"));
    assert!(!uni_sec.contains('\u{FFFD}'), "no split surrogate pair");
    assert!(uni_sec.contains("… [3004 chars omitted]"), "truthful UTF-16 omission count across surrogate-pair boundaries: {uni_sec}");
    assert!(uni_sec.contains(&"한".repeat(SUMMARY_TOOL_HEAD_CHARS - 1)) && uni_sec.contains(&"나".repeat(SUMMARY_TOOL_TAIL_CHARS - 1)));
}

#[tokio::test]
async fn tool_projection_redacts_secrets_across_cuts_pairs_parallel_calls_distinguishes_states_and_keeps_user_answers_whole() {
    use mixdog_agent::compact::conversation::SUMMARY_TOOL_HEAD_CHARS;
    use mixdog_agent::compact::conversation::SUMMARY_TOOL_TAIL_CHARS;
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

    // Secrets placed right across both the head cut and the len-tail cut so slicing before redaction would split key from value and leak.
    let secret_result = format!(
        "{} Authorization: Bearer TOPSECRET_HEAD_SPAN_999\n{} api_key=TOPSECRET_TAIL_SPAN_888\n{}",
        "p".repeat(SUMMARY_TOOL_HEAD_CHARS - 30),
        "m".repeat(3_500),
        "q".repeat(SUMMARY_TOOL_TAIL_CHARS - 20),
    );
    // Serialized `{"note":"` is 9 units; unredacted `ARG_SECRET_SPAN_777` straddles SUMMARY_TOOL_HEAD_CHARS.
    let secret_arg = format!("{} token=ARG_SECRET_SPAN_777\n{}", "a".repeat(SUMMARY_TOOL_HEAD_CHARS - 27), "b".repeat(SUMMARY_TOOL_TAIL_CHARS + 3_000));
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
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;
    use mixdog_js::utf16_len;

    // A. No fixed 160,000 UTF-16 character ceiling: a backlog several times 160k UTF-16 units that fits
    // a large-window route's own token budget goes in one request.
    {
        let sender = Arc::new(Scripted::answering(vec![valid_summary("single-large")]));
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
            let body = format!("REC-{i:02} {}", "word ".repeat(3_500));
            messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "path": format!("{id}.rs") }))]));
            messages.push(AgentMessage::tool_text(&id, &body, ToolKind::Normal));
        }
        let (_, got) = handoff.summarize(&messages, 500_000).await.expect("fits large-window route in one call");
        let prompts = sender.prompts();
        assert_eq!(prompts.len(), 1, "backlog fitting route token budget must not split: {}", prompts.len());
        assert_eq!(got.calls, 1);
        let composed = utf16_len(COMPACTION_SYSTEM_PROMPT) + utf16_len(&prompts[0]);
        assert!(composed > 3 * 160_000, "backlog must be several times 160k UTF-16 units: {composed}");
        assert!(prompts[0].contains("<active-request>"), "the request carries the active request");
        // Every record arrives in chronological order, none omitted.
        let mut last_pos = 0usize;
        for i in 0..32 {
            let needle = format!("REC-{i:02} ");
            let pos = prompts[0].find(&needle).unwrap_or_else(|| panic!("missing {needle}"));
            assert!(pos >= last_pos, "{needle} out of order");
            last_pos = pos;
        }
        assert!(!prompts[0].contains("chars omitted"), "a history the route holds whole reaches it with every read uncut");
    }

    // B. Calibrated route token bound alone: the only route (12,000 window, cal 1.25) is MUCH smaller than the
    // source (200,000), so its one request carries the newest records that fit and leaves the oldest out.
    // Worked by hand: the output reserve is 15% of 12,000 = 1,800, the input budget (12,000 - 1,800) / 1.25 = 8,160, and the
    // one call is sized at 85% of that: 6,936 tokens.
    {
        fresh!(meter, _ctx, &NoAttachments);
        let sender = Arc::new(Scripted::answering(vec![valid_summary("newest")]));
        let route_window = 12_000u64;
        let compact_budget = 100_000u64;
        let calibration = 1.25f64;
        let expected_call_budget = 6_936u64;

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
        let (step, got) = handoff.summarize(&messages, compact_budget).await.expect("summarizes what fits the smaller route window");
        assert_eq!((step, got.calls), (RouteStep::Maintainer, 1));
        let prompts = sender.prompts();
        assert_eq!(prompts.len(), 1, "one request, not one per piece");
        let mut sys = AgentMessage::user(COMPACTION_SYSTEM_PROMPT);
        sys.message.role = Role::System;
        let tokens = meter.messages(&[sys, AgentMessage::user(prompts[0].clone())]);
        assert!(tokens <= expected_call_budget, "tokens {tokens} > route call budget {expected_call_budget}");
        assert!(prompts[0].contains("SMALL-09 "), "the newest record is summarized");
        assert!(!prompts[0].contains("SMALL-00 "), "the oldest record is what is left out");
    }
}

#[tokio::test]
async fn a_record_larger_than_every_routes_window_fails_the_compaction_with_nothing_sent() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let sender = Arc::new(Scripted::answering(vec![valid_summary("never")]));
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

    assert!(handoff.summarize(&messages, 100_000).await.is_err(), "a record is never summarized in pieces");
    assert!(sender.prompts().is_empty());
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

    // B. A provider-reported overflow of the Maintainer's one request is that route's answer: nothing smaller is
    //    sent to it, and Session summarizes the whole history.
    {
        struct Overflowing {
            sent: Mutex<Vec<String>>,
        }
        #[async_trait]
        impl SummarySender for Overflowing {
            async fn send(&self, _: &str, prompt: &str, _: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
                self.sent.lock().unwrap().push(prompt.to_owned());
                Err(SummaryFailure::Overflow("context_length_exceeded".into()))
            }
        }

        let maintainer_sender = Arc::new(Overflowing { sent: Mutex::new(Vec::new()) });
        let session_sender = Arc::new(Scripted::answering(vec![valid_summary("whole-on-session")]));
        let resolver = Arc::new(MapResolver(vec![
            RouteSpec {
                step: RouteStep::Maintainer,
                provider: "p",
                model: "small",
                context_window: 200_000,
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
        assert_eq!((step, got.summary), (RouteStep::Session, valid_summary("whole-on-session")));
        assert_eq!(maintainer_sender.sent.lock().unwrap().len(), 1, "an overflowing route is not sent a smaller request");
        let session_prompts = session_sender.prompts();
        assert_eq!(session_prompts.len(), 1);
        assert!(!session_prompts[0].contains("<previous-summary>"), "nothing of the failed route is carried over");
        assert!(session_prompts[0].contains("OVF-0 ") && session_prompts[0].contains("OVF-7 "), "the whole history reaches session");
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

    let first_summary = "## Goal\n- Verify timeout and retry defaults\n\n## Constraints & Preferences\n- (none)\n\n## User Messages\n- Verify timeout and retry defaults\n\n## Progress\n### Done\n- Inspected config and retry\n\n### In Progress\n- (none)\n\n### Blocked\n- (none)\n\n## Key Decisions\n- (none)\n\n## Next Steps\n- Confirm retry override\n\n## Critical Context\n- `src/config.rs` / DEFAULT_TIMEOUT — confirmed 30s default timeout\n- `src/retry.rs` / MAX_RETRIES — initial read showed 3 retries\n\n## Relevant Files\n- src/config.rs: timeout default\n- src/retry.rs: retry limit";
    let second_summary = "## Goal\n- Verify timeout and retry defaults\n\n## Constraints & Preferences\n- (none)\n\n## User Messages\n- Verify timeout and retry defaults\n\n## Progress\n### Done\n- Inspected config and retry override\n\n### In Progress\n- (none)\n\n### Blocked\n- (none)\n\n## Key Decisions\n- (none)\n\n## Next Steps\n- (none)\n\n## Critical Context\n- `src/config.rs` / DEFAULT_TIMEOUT — confirmed 30s default timeout\n- `src/retry.rs` / effective_retries — corrected: production override raises limit to 5 retries\n\n## Relevant Files\n- src/config.rs: timeout default\n- src/retry.rs: retry override";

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
            model: None,
        }))
    }
}

#[tokio::test(start_paused = true)]
async fn a_request_past_its_deadline_fails_that_route_and_the_next_route_summarizes_the_whole_history() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let mut messages = vec![AgentMessage::user("timeout check")];
    for i in 0..16 {
        let id = format!("t{i}");
        messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "path": format!("{id}.rs") }))]));
        messages.push(AgentMessage::tool_text(&id, &format!("FACT_{i} {}", "word ".repeat(600)), ToolKind::Normal));
    }

    // The Maintainer's request stalls 200ms > 100ms: it expires as NextRoute and Session writes the summary.
    let maint = Arc::new(DelayedSender::new(vec![200], Vec::new()));
    let session = Arc::new(DelayedSender::new(
        vec![20],
        vec![SummaryResponse {
            text: valid_summary("session-after-timeout"),
            tool_call: false,
            stop: Some(StopReason::EndTurn),
            usage: Some(Usage { input_tokens: 40, output_tokens: 9, ..Usage::default() }),
            input_excludes_cache: false,
            model: None,
        }],
    ));
    let resolver = Arc::new(MapResolver(vec![
        RouteSpec { step: RouteStep::Maintainer, provider: "p", model: "slow", context_window: 200_000, calibration: 1.0, sender: maint.clone() },
        RouteSpec { step: RouteStep::Session, provider: "p", model: "big", context_window: 200_000, calibration: 1.0, sender: session.clone() },
    ]));
    let mut handoff = planned_handoff(SummaryMode::Maintainer, 200_000, 1, resolver);
    handoff.config.timeout_ms = Some(100);
    let (step, got) = handoff.summarize(&messages, 100_000).await.expect("falls to session after timeout");
    assert_eq!((step, got.summary), (RouteStep::Session, valid_summary("session-after-timeout")));
    assert_eq!(maint.prompts().len(), 1, "the timed-out route is not asked again");
    let prompts = session.prompts();
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("FACT_0 ") && prompts[0].contains("FACT_15 "), "session summarizes the whole history");
    assert_eq!(got.calls, 1);
    let usage = got.usage.expect("usage");
    assert_eq!((usage.input_tokens, usage.output_tokens), (40, 9));
}

#[tokio::test]
async fn usage_from_rejected_routes_and_fallen_back_forks_is_accumulated_into_generated_usage() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    // Smart mode: warm fork (empty, cache-excluding: in=100, out=7, cache_read=900)
    // -> Maintainer refused (in=60, out=20)
    // -> Lighter succeeds (in=80, out=15, cache_read=2, input_excludes_cache=false).
    {
        fresh!(_meter, ctx, &NoAttachments);
        let mut messages = vec![AgentMessage::user("count all spent tokens")];
        for i in 0..10 {
            let id = format!("u{i}");
            messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "path": format!("{id}.rs") }))]));
            messages.push(AgentMessage::tool_text(&id, &format!("USAGE-{i} {}", "word ".repeat(600)), ToolKind::Normal));
        }
        let maint = Arc::new(OutcomeSender::with_outcomes(vec![Ok(SummaryResponse {
            text: "refused".into(),
            tool_call: false,
            stop: Some(StopReason::Refusal),
            usage: Some(Usage { input_tokens: 60, output_tokens: 20, ..Usage::default() }),
            input_excludes_cache: false,
            model: None,
        })]));
        // The fork was the session route's request: nothing isolated follows on it.
        let own = Arc::new(Scripted::answering(vec![valid_summary("never")]));
        let lighter = Arc::new(OutcomeSender::with_outcomes(vec![Ok(SummaryResponse {
            text: valid_summary("lighter-final"),
            tool_call: false,
            stop: Some(StopReason::EndTurn),
            usage: Some(Usage { input_tokens: 80, output_tokens: 15, cache_read_tokens: 2, ..Usage::default() }),
            input_excludes_cache: false,
            model: None,
        })]));
        let resolver = MapResolver(vec![
            RouteSpec { step: RouteStep::Maintainer, provider: "p", model: "m-maint", context_window: 200_000, calibration: 1.0, sender: maint },
            RouteSpec { step: RouteStep::Lighter, provider: "p", model: "m-light", context_window: 200_000, calibration: 1.0, sender: lighter },
            RouteSpec { step: RouteStep::Session, provider: "p", model: "m", context_window: 200_000, calibration: 1.0, sender: own.clone() },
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
            spent: None,
        };
        let (step, got) = summary_run::summarize_on_plan(&cx, &summary_run::plan(SummaryMode::Smart, true)).await.expect("lighter succeeds");
        assert_eq!(step, RouteStep::Lighter);
        assert!(own.prompts().is_empty());
        assert!(!got.input_excludes_cache);
        let usage = got.usage.expect("accumulated usage");
        // CacheExcludingFork restated into input_excludes_cache=false: input = 100 + 900 = 1000.
        assert_eq!(usage.input_tokens, 1000 + 60 + 80);
        assert_eq!(usage.output_tokens, 7 + 20 + 15);
        assert_eq!(usage.cache_read_tokens, 900 + 2);
    }

    // Maintainer mode with warm cache: Maintainer rejected with usage -> Session warm fork succeeds -> usage summed.
    {
        fresh!(_meter, ctx, &NoAttachments);
        let messages = dialogue();
        let maint = Arc::new(OutcomeSender::with_outcomes(vec![Ok(SummaryResponse {
            text: "refused".into(),
            tool_call: false,
            stop: Some(StopReason::Refusal),
            usage: Some(Usage { input_tokens: 45, output_tokens: 8, ..Usage::default() }),
            input_excludes_cache: false,
            model: None,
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
            spent: None,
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

    // A ~35K-token history.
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

    // B. Custom/unlisted Maintainer route with context_window == 0 on a 200K session: no window is assumed
    //    for it, so it is sent the whole history in one request.
    {
        let maint = Arc::new(Scripted::answering(vec![valid_summary("maint-whole")]));
        let session = Arc::new(Scripted::answering(vec![valid_summary("unused-session")]));
        let resolver = Arc::new(MapResolver(vec![
            RouteSpec { step: RouteStep::Maintainer, provider: "custom", model: "unlisted-maint", context_window: 0, calibration: 1.0, sender: maint.clone() },
            RouteSpec { step: RouteStep::Session, provider: "anthropic", model: "opus", context_window: 200_000, calibration: 1.0, sender: session.clone() },
        ]));
        let handoff = planned_handoff(SummaryMode::Maintainer, 200_000, 1, resolver);
        let (step, got) = handoff.summarize(&messages, 100_000).await.expect("custom maintainer with unknown window succeeds");
        assert_eq!((step, got.calls), (RouteStep::Maintainer, 1));
        let prompts = maint.prompts();
        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].contains("WIN-0 ") && prompts[0].contains("WIN-34 "), "the whole history in the one request");
        assert!(session.prompts().is_empty());
    }
}

#[tokio::test]
async fn schema_repair_takes_the_goal_from_the_active_request() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let active_task = "Deploy the blue-green cutover script";
    // The answer omits `## Goal` and triggers schema repair.
    let sender = Arc::new(Scripted::answering(vec!["Found stale lockfile in deploy/cutover.sh blocking step 2.".to_owned()]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "p",
        model: "m",
        context_window: 200_000,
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

    let (_, got) = handoff.summarize(&messages, 100_000).await.expect("repaired");
    let prompts = sender.prompts();
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("<active-request>") && prompts[0].contains(active_task), "the request carries orientation");
    assert!(got.repaired);
    assert!(summary_is_schema_valid(&got.summary), "{}", got.summary);
    assert!(got.summary.contains(&format!("## Goal\n- {active_task}")), "repaired Goal must come from active_request, got:\n{}", got.summary);
}

#[tokio::test]
async fn isolated_summary_keeps_typical_file_reads_whole_for_handoff() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let sender = Arc::new(Scripted::answering(vec![valid_summary("full-read")]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "google",
        model: "gemini-2.5-pro",
        context_window: 256_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let handoff = planned_handoff(SummaryMode::Session, 256_000, 1, resolver);

    // ~18 KB file read (median ACP read is ~13.5 KB, p90 ~27 KB) with the decisive finding in the middle,
    // which the old 4,000-head / 1,500-tail cut dropped before the isolated summarizer ever saw it.
    let file_body = format!(
        "{}\nfn check_rollover_guard() {{ /* DECISIVE_MIDDLE_FINDING_LINE_420 */ }}\n{}",
        "let padding_head = 1;\n".repeat(400),
        "let padding_tail = 2;\n".repeat(400),
    );
    assert!(file_body.len() > 16_000 && file_body.len() < 24_000);

    let messages = vec![
        AgentMessage::user("Fix the rollover loop"),
        AgentMessage::assistant(String::new(), vec![call("r1", "read", json!({ "file_path": "src/runs.rs" }))]),
        AgentMessage::tool_text("r1", &file_body, ToolKind::Normal),
    ];

    handoff.summarize(&messages, 38_400).await.expect("summarizes");
    let prompt = &sender.prompts()[0];
    assert!(prompt.contains("DECISIVE_MIDDLE_FINDING_LINE_420"), "middle of a ~18 KB read must reach the isolated summarizer: {prompt}");
    assert!(!prompt.contains("chars omitted"), "typical ~18 KB file read must not be cropped: {prompt}");
}

/// Compares the sent output cap against the remaining-room formula on the metered prompt because the exact room depends on the meter's token count.
#[tokio::test]
async fn isolated_summary_narrows_provider_limit_to_remaining_window_room() {
    use mixdog_agent::compact::summary_run::ISOLATED_SUMMARY_MAX_OUTPUT_TOKENS;
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;
    use mixdog_agent::compact::summary_run::isolated_summary_output_tokens;
    use mixdog_ai::providers::anthropic::{AnthropicCodec, AnthropicConfig, Flavor, ModelCaps};
    use mixdog_ai::providers::compat::chat::CustomReplay;
    use mixdog_ai::providers::compat::{CompatChatCodec, CompatConfig, CompatProfile};
    use mixdog_ai::providers::custom;
    use mixdog_core_api::domain::provider::{Content, Message, ModelRequest, RequestOptions, WireCodec};

    assert_eq!(isolated_summary_output_tokens(256_000, 38_400), ISOLATED_SUMMARY_MAX_OUTPUT_TOKENS);
    assert_eq!(isolated_summary_output_tokens(256_000, 8_000), 8_000);
    assert_eq!(isolated_summary_output_tokens(12_000, 100_000), 1_800);

    struct WireCapture {
        codec: Arc<dyn WireCodec>,
        model_max_output_tokens: Option<u32>,
        reply: String,
        reply_tokens: u64,
        calls: Mutex<Vec<(Option<u64>, Option<u64>, Value, String, String)>>,
    }

    #[async_trait]
    impl SummarySender for WireCapture {
        async fn send(&self, system: &str, prompt: &str, call: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
            let request = ModelRequest {
                model: call.model.clone(),
                messages: vec![Message::new(Role::System, Content::Text(system.into())), Message::new(Role::User, Content::Text(prompt.into()))],
                tools: Vec::new(),
                options: RequestOptions {
                    model_max_output_tokens: self.model_max_output_tokens,
                    max_output_tokens_override: call.max_output_tokens.map(|n| u32::try_from(n).unwrap_or(u32::MAX)),
                    max_output_tokens_at_most: call.max_output_tokens_at_most.map(|n| u32::try_from(n).unwrap_or(u32::MAX)),
                    ..RequestOptions::default()
                },
            };
            let body: Value = serde_json::from_slice(&self.codec.encode(&request).expect("encodes").body).expect("json body");
            let wire_limit = body.get("max_tokens").and_then(Value::as_u64);
            let stop = if wire_limit.is_some_and(|limit| self.reply_tokens > limit) { StopReason::MaxTokens } else { StopReason::EndTurn };
            self.calls.lock().unwrap().push((call.max_output_tokens, call.max_output_tokens_at_most, body, system.to_owned(), prompt.to_owned()));
            Ok(SummaryResponse { text: self.reply.clone(), tool_call: false, stop: Some(stop), usage: None, input_excludes_cache: false, model: None })
        }
    }

    let custom_chat = || custom::chat_codec("custom-vllm", "https://llm.example.test/v1", CustomReplay(Arc::new(|_: &ModelRequest| false)));
    let anthropic_with = |cap: u32| -> Arc<dyn WireCodec> {
        let config = AnthropicConfig::new(Arc::new(move |_: &str| Some(ModelCaps { max_output_tokens: Some(cap), ..ModelCaps::default() })));
        Arc::new(AnthropicCodec::new(Flavor::ApiKey, config))
    };

    fresh!(meter, _ctx, &NoAttachments);
    // The prompt is counted with the 0.85 headroom its own budget is sized by, so an estimate that runs low still fits.
    let room = |window: u64, prompt_tokens: u64, calibration: f64| window - ((prompt_tokens as f64) * calibration / 0.85).ceil() as u64;
    let measure = |system: &str, prompt: &str| {
        let mut sys = AgentMessage::user(system);
        sys.message.role = Role::System;
        meter.messages(&[sys, AgentMessage::user(prompt)])
    };

    // 1. Failing uncommitted request: custom chat-compatible (`OutputLimit::MaxTokens`, default model_max_output_tokens = 16,384)
    //    on a 20,000-token window with a ~9k-token prompt. Without narrowing, prompt (~9k) + 16,384 > 20,000 (400 -> CompactFailed).
    //    Unlike HEAD (which capped to the 3,000 reserve), the wire carries the full remaining room (window - calibrated prompt).
    let medium_body = "finding ".repeat(4_000);
    let medium_messages = vec![
        AgentMessage::user("Investigate all callers"),
        AgentMessage::assistant(String::new(), vec![call("r1", "read", json!({ "file_path": "src/lib.rs" }))]),
        AgentMessage::tool_text("r1", &medium_body, ToolKind::Normal),
    ];
    let small_sender = Arc::new(WireCapture {
        codec: custom_chat(),
        model_max_output_tokens: Some(16_384),
        reply: valid_summary("window-fit"),
        reply_tokens: 100,
        calls: Mutex::new(Vec::new()),
    });
    let small_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "custom-vllm",
        model: "qwen-20k",
        context_window: 20_000,
        calibration: 1.0,
        sender: small_sender.clone(),
    }]));
    planned_handoff(SummaryMode::Session, 20_000, 1, small_resolver).summarize(&medium_messages, 100_000).await.expect("summarizes on 20k custom chat route");
    {
        let calls = small_sender.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let (override_cap, at_most, body, system, prompt) = &calls[0];
        let prompt_tokens = measure(system, prompt);
        let expected_room = room(20_000, prompt_tokens, 1.0);
        assert!(prompt_tokens + 16_384 > 20_000, "test setup must overflow 20k window when uncapped (prompt={prompt_tokens})");
        assert_eq!(*override_cap, None);
        assert_eq!(*at_most, Some(expected_room));
        let sent_limit = body["max_tokens"].as_u64().expect("max_tokens sent");
        assert_eq!(sent_limit, expected_room);
        assert!(prompt_tokens + sent_limit < 20_000, "prompt + max_tokens fits 20k window with room for the estimate to run low");
        assert!(sent_limit > 3_000, "must not cut to HEAD's reserve, 15% of the 20,000 window ({sent_limit})");
        assert!(sent_limit < 16_384, "must narrow below custom default ({sent_limit})");
    }

    // Calibration > 1.0 scales the estimated prompt tokens before subtracting from the window.
    let cal_sender = Arc::new(WireCapture {
        codec: custom_chat(),
        model_max_output_tokens: Some(16_384),
        reply: valid_summary("calibrated"),
        reply_tokens: 100,
        calls: Mutex::new(Vec::new()),
    });
    let cal_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "custom-vllm",
        model: "qwen-20k",
        context_window: 20_000,
        calibration: 1.25,
        sender: cal_sender.clone(),
    }]));
    planned_handoff(SummaryMode::Session, 20_000, 1, cal_resolver).summarize(&medium_messages, 100_000).await.expect("summarizes with calibration");
    {
        let calls = cal_sender.calls.lock().unwrap();
        let (_, at_most, body, system, prompt) = &calls[0];
        let expected_room = room(20_000, measure(system, prompt), 1.25);
        assert_eq!(*at_most, Some(expected_room));
        assert_eq!(body["max_tokens"], expected_room);
    }

    // 2. Failing-at-HEAD Anthropic route: at HEAD `output_cap` was `None` on Anthropic, so a 64,000-limit
    //    model on a 70,000-token window with a ~9k-token prompt sent `max_tokens = 64,000` (prompt + 64,000 > 70,000).
    //    With `max_output_tokens_at_most`, the wire narrows `max_tokens` to `70,000 - prompt_tokens`.
    let tight_anthropic = Arc::new(WireCapture {
        codec: anthropic_with(64_000),
        model_max_output_tokens: None,
        reply: valid_summary("tight-anthropic"),
        reply_tokens: 100,
        calls: Mutex::new(Vec::new()),
    });
    let tight_anthropic_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "anthropic",
        model: "claude-sonnet-4-6",
        context_window: 70_000,
        calibration: 1.0,
        sender: tight_anthropic.clone(),
    }]));
    planned_handoff(SummaryMode::Session, 70_000, 1, tight_anthropic_resolver)
        .summarize(&medium_messages, 100_000)
        .await
        .expect("summarizes on 70k Anthropic route without overflowing window");
    {
        let calls = tight_anthropic.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let (override_cap, at_most, body, system, prompt) = &calls[0];
        let prompt_tokens = measure(system, prompt);
        let expected_room = room(70_000, prompt_tokens, 1.0);
        assert!(prompt_tokens + 64_000 > 70_000, "HEAD's uncapped 64k would overflow 70k window (prompt={prompt_tokens})");
        assert_eq!(*override_cap, None);
        assert_eq!(*at_most, Some(expected_room));
        assert_eq!(body["max_tokens"], expected_room);
    }

    // 3. Large-window Anthropic route: keeps the model's 64,000 limit when remaining room allows,
    //    so a summary longer than 16,384 tokens is accepted whole instead of being cut.
    let small_messages = vec![
        AgentMessage::user("Investigate all callers"),
        AgentMessage::assistant(String::new(), vec![call("r1", "read", json!({ "file_path": "src/lib.rs" }))]),
        AgentMessage::tool_text("r1", "pub fn main_logic() {}", ToolKind::Normal),
    ];
    let long_summary = format!("{}\n{}", valid_summary("long-anthropic"), "- fact alpha beta gamma delta\n".repeat(3_500));
    let long_summary_tokens = meter.messages(&[AgentMessage::user(&long_summary)]);
    assert!(long_summary_tokens > ISOLATED_SUMMARY_MAX_OUTPUT_TOKENS, "summary must exceed 16,384 tokens (got {long_summary_tokens})");
    assert!(long_summary_tokens < 64_000, "summary must fit 64,000 model limit (got {long_summary_tokens})");
    let large_anthropic = Arc::new(WireCapture {
        codec: anthropic_with(64_000),
        model_max_output_tokens: None,
        reply: long_summary.clone(),
        reply_tokens: long_summary_tokens,
        calls: Mutex::new(Vec::new()),
    });
    let large_anthropic_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "anthropic",
        model: "claude-sonnet-4-6",
        context_window: 200_000,
        calibration: 1.0,
        sender: large_anthropic.clone(),
    }]));
    let (_, generated) = planned_handoff(SummaryMode::Session, 200_000, 1, large_anthropic_resolver)
        .summarize(&small_messages, 64_000)
        .await
        .expect("large-window Anthropic summary >16,384 tokens must be accepted whole");
    assert_eq!(large_anthropic.calls.lock().unwrap()[0].2["max_tokens"], 64_000);
    assert_eq!(generated.summary.trim(), long_summary.trim());

    // 3. Low model limit is never raised, and a route that sent no limit at HEAD still sends none.
    let low_chat = Arc::new(WireCapture {
        codec: custom_chat(),
        model_max_output_tokens: Some(4_096),
        reply: valid_summary("low-chat"),
        reply_tokens: 100,
        calls: Mutex::new(Vec::new()),
    });
    let low_chat_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "custom-vllm",
        model: "low-out",
        context_window: 256_000,
        calibration: 1.0,
        sender: low_chat.clone(),
    }]));
    planned_handoff(SummaryMode::Session, 256_000, 1, low_chat_resolver).summarize(&small_messages, 38_400).await.expect("summarizes on low-limit chat route");
    assert_eq!(low_chat.calls.lock().unwrap()[0].2["max_tokens"], 4_096);

    let low_anthropic = Arc::new(WireCapture {
        codec: anthropic_with(8_192),
        model_max_output_tokens: None,
        reply: valid_summary("low-anthropic"),
        reply_tokens: 100,
        calls: Mutex::new(Vec::new()),
    });
    let low_anthropic_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "anthropic",
        model: "claude-3-5-haiku",
        context_window: 200_000,
        calibration: 1.0,
        sender: low_anthropic.clone(),
    }]));
    planned_handoff(SummaryMode::Session, 200_000, 1, low_anthropic_resolver)
        .summarize(&small_messages, 38_400)
        .await
        .expect("summarizes on low-limit anthropic route");
    assert_eq!(low_anthropic.calls.lock().unwrap()[0].2["max_tokens"], 8_192);

    let openrouter_sender = Arc::new(WireCapture {
        codec: Arc::new(CompatChatCodec::new(CompatProfile::openrouter(), CompatConfig::default())),
        model_max_output_tokens: None,
        reply: valid_summary("openrouter"),
        reply_tokens: 100,
        calls: Mutex::new(Vec::new()),
    });
    let openrouter_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "openrouter",
        model: "openai/gpt-4.1",
        context_window: 20_000,
        calibration: 1.0,
        sender: openrouter_sender.clone(),
    }]));
    planned_handoff(SummaryMode::Session, 20_000, 1, openrouter_resolver)
        .summarize(&small_messages, 100_000)
        .await
        .expect("summarizes on openrouter without injecting max_tokens");
    assert!(openrouter_sender.calls.lock().unwrap()[0].2.get("max_tokens").is_none());
}

/// Defect caught: a route too small for the history accepted it with its older reads cut, although the next
/// route holds it whole: the finding in the middle of a read never reached the summary.
#[tokio::test]
async fn a_history_the_next_route_holds_whole_is_not_sent_cut_to_a_smaller_route_tried_first() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let small = Arc::new(Scripted::answering(vec![valid_summary("small")]));
    let large = Arc::new(Scripted::answering(vec![valid_summary("large")]));
    let resolver = Arc::new(MapResolver(vec![
        RouteSpec { step: RouteStep::Maintainer, provider: "p", model: "small-maintainer", context_window: 64_000, calibration: 1.0, sender: small.clone() },
        RouteSpec { step: RouteStep::Session, provider: "anthropic", model: "huge", context_window: 2_000_000, calibration: 1.0, sender: large.clone() },
    ]));
    let mut messages = vec![AgentMessage::user("find why the retry is unsafe")];
    for i in 0..10 {
        let id = format!("r{i:02}");
        let body = format!("{}\nMIDDLE-FINDING-{i:02}\n{}", "alpha beta gamma delta epsilon\n".repeat(600), "alpha beta gamma delta epsilon\n".repeat(600));
        messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "path": format!("{id}.rs") }))]));
        messages.push(AgentMessage::tool_text(&id, &body, ToolKind::Normal));
    }
    let (step, _) =
        planned_handoff(SummaryMode::Maintainer, 2_000_000, 1, resolver).summarize(&messages, 500_000).await.expect("the larger route summarizes it");
    assert_eq!(step, RouteStep::Session);
    assert_eq!(small.prompts().len(), 0, "the route it does not fit is sent nothing");
    let prompts = large.prompts();
    assert_eq!(prompts.len(), 1);
    for i in 0..10 {
        assert!(prompts[0].contains(&format!("MIDDLE-FINDING-{i:02}")), "read {i} reaches the summary whole");
    }
    assert!(!prompts[0].contains("chars omitted"));
}

/// Defect caught: a history no route's window holds whole, composed of large older `read`/`grep` results,
/// must progressively trim older successful `read`/`grep` bodies while preserving middle files of batch reads,
/// `shell`/`edit`/failed outputs, and all parallel calls in the newest two assistant tool groups.
#[tokio::test]
async fn large_isolated_summary_trims_older_read_grep_while_protecting_two_recent_parallel_groups_and_keeping_middle_batch_files() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;
    use mixdog_core_api::domain::provider::ToolCall;

    const ROUTE_WINDOW: u64 = 100_000;
    let call = |id: &str, name: &str, arguments: serde_json::Value| ToolCall { id: id.into(), name: name.into(), arguments, native_type: None };
    let big_body = |tag: &str| {
        format!("[lines 1-900]\n{tag}_HEAD\n{}\n{tag}_TAIL\n[lines 1-900 of 1200; offset:901 for more]", "alpha beta gamma delta epsilon\n".repeat(1_300))
    };
    let batch_body = format!(
        "read 3 (1 failed)\n\nsrc/batch_a.rs [ok]\n[lines 1-300]\nBATCH_A_HEAD\n{}\nBATCH_A_TAIL\n\nsrc/batch_mid.rs [ok]\n[lines 20-320]\nBATCH_MID_HEAD\n{}\nBATCH_MID_TAIL\n\nsrc/batch_err.rs [error]\nError: cannot read src/batch_err.rs (permission denied)",
        "batch_a_line_payload\n".repeat(800),
        "batch_mid_line_payload\n".repeat(800),
    );
    let shell_body = format!("SHELL_OLD_HEAD\n{}\nSHELL_OLD_TAIL", "test runner output line\n".repeat(600));
    let failed_read_body = format!("FAILED_READ_HEAD\n{}\nFAILED_READ_TAIL", "io error details line\n".repeat(600));

    let mut messages = vec![AgentMessage::user("investigate the compaction pipeline")];
    // Older batch read + 6 older single reads + grep + shell + failed read -> > 80K tokens total.
    messages.push(AgentMessage::assistant(
        String::new(),
        vec![call("b1", "read", json!({ "file_path": ["src/batch_a.rs", "src/batch_mid.rs", "src/batch_err.rs"] }))],
    ));
    messages.push(AgentMessage::tool_text("b1", batch_body, ToolKind::Normal));
    for i in 1..=6 {
        let id = format!("old_r{i}");
        messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "file_path": format!("src/old_{i}.rs") }))]));
        messages.push(AgentMessage::tool_text(&id, big_body(&format!("OLD_R{i}")), ToolKind::Normal));
    }
    messages.push(AgentMessage::assistant(String::new(), vec![call("g1", "grep", json!({ "pattern": "compact" }))]));
    messages.push(AgentMessage::tool_text("g1", big_body("OLD_GREP"), ToolKind::Normal));
    messages.push(AgentMessage::assistant(String::new(), vec![call("sh1", "shell", json!({ "command": "cargo nextest" }))]));
    messages.push(AgentMessage::tool_text("sh1", shell_body.clone(), ToolKind::Normal));
    messages.push(AgentMessage::assistant(String::new(), vec![call("rf1", "read", json!({ "file_path": "src/denied.rs" }))]));
    messages.push(AgentMessage::tool_text("rf1", failed_read_body.clone(), ToolKind::Error));

    // Newest 2 parallel tool groups (2 calls each = 4 protected tool records).
    let rec_body_1a = big_body("RECENT_G1_A");
    let rec_body_1b = big_body("RECENT_G1_B");
    let rec_body_2a = big_body("RECENT_G2_A");
    let rec_body_2b = big_body("RECENT_G2_B");
    messages.push(AgentMessage::assistant(
        String::new(),
        vec![call("rg1a", "read", json!({ "file_path": "src/recent_1a.rs" })), call("rg1b", "read", json!({ "file_path": "src/recent_1b.rs" }))],
    ));
    messages.push(AgentMessage::tool_text("rg1a", rec_body_1a.clone(), ToolKind::Normal));
    messages.push(AgentMessage::tool_text("rg1b", rec_body_1b.clone(), ToolKind::Normal));
    messages.push(AgentMessage::assistant(
        String::new(),
        vec![call("rg2a", "read", json!({ "file_path": "src/recent_2a.rs" })), call("rg2b", "read", json!({ "file_path": "src/recent_2b.rs" }))],
    ));
    messages.push(AgentMessage::tool_text("rg2a", rec_body_2a.clone(), ToolKind::Normal));
    messages.push(AgentMessage::tool_text("rg2b", rec_body_2b.clone(), ToolKind::Normal));
    messages.push(AgentMessage::user("continue the analysis"));

    let sender = Arc::new(Scripted::answering(vec![valid_summary("trimmed-ok")]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "anthropic",
        model: "claude-haiku-4-5",
        context_window: ROUTE_WINDOW,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let (step, _) = planned_handoff(SummaryMode::Session, 256_000, 1, resolver)
        .summarize(&messages, 38_400)
        .await
        .expect("large summary must succeed after progressive trimming");
    assert_eq!(step, RouteStep::Session);

    let sent = sender.prompts();
    assert_eq!(sent.len(), 1);
    let prompt = &sent[0];
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let mut sys = AgentMessage::user(COMPACTION_SYSTEM_PROMPT);
    sys.message.role = Role::System;
    let prompt_tokens = meter.messages(&[sys, AgentMessage::user(prompt.clone())]);
    assert!(prompt_tokens < ROUTE_WINDOW, "trimmed prompt must fit the route's window (got {prompt_tokens})");
    assert!(prompt.contains("OLD_R1_HEAD") && prompt.contains("OLD_R1_TAIL"), "the oldest read is cut, not left out");
    assert!(!prompt.contains(&big_body("OLD_R1")), "the oldest read is cut");

    // Key-file guidance sentence is present in the summary prompt.
    assert!(prompt.contains("record `path:symbol` or the delivered line range (when known)"), "guidance missing");

    // Batch read preserves all entries including middle file and error entry verbatim.
    for needle in [
        "src/batch_a.rs [ok]",
        "BATCH_A_HEAD",
        "src/batch_mid.rs [ok]",
        "[lines 20-320]",
        "BATCH_MID_HEAD",
        "BATCH_MID_TAIL",
        "src/batch_err.rs [error]\nError: cannot read src/batch_err.rs (permission denied)",
    ] {
        assert!(prompt.contains(needle), "missing batch needle {needle:?}");
    }

    // Shell, failed read, and all 4 calls of the newest 2 parallel groups remain verbatim.
    assert!(prompt.contains(&shell_body), "shell output must stay verbatim");
    assert!(prompt.contains(&failed_read_body), "failed read must stay verbatim");
    for recent in [&rec_body_1a, &rec_body_1b, &rec_body_2a, &rec_body_2b] {
        assert!(prompt.contains(recent), "newest two parallel tool groups must stay verbatim");
    }
}

/// Defect caught: on a first compaction (no previous summary) of a single-instruction turn whose user
/// message is followed by a `<system-reminder>` row (`Source::SkillContext` or `Source::Hook`),
/// removing the latest instruction leaves the reminder at row 0, and `split_fresh_source` moves that
/// reminder into `protected_prefix` (dropping it from `head`). Without remapping `SummaryTrimPlan`
/// indices through `split_fresh_source`, every candidate index shifts by +1 and trims the next record
/// (`shell`, assistant prose, or the first protected recent tool group).
#[tokio::test]
async fn first_compaction_with_leading_skill_reminder_keeps_trim_indices_aligned_and_preserves_shell_and_prose() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;
    use mixdog_core_api::domain::provider::ToolCall;

    const ROUTE_WINDOW: u64 = 100_000;
    let call = |id: &str, name: &str, arguments: serde_json::Value| ToolCall { id: id.into(), name: name.into(), arguments, native_type: None };
    let big_body = |tag: &str| {
        format!("[lines 1-900]\n{tag}_HEAD\n{}\n{tag}_TAIL\n[lines 1-900 of 1200; offset:901 for more]", "alpha beta gamma delta epsilon\n".repeat(1_300))
    };

    let shell_body = format!(
        "SHELL_HEAD\n{}\nSHELL_MIDDLE_INVARIANT_MARKER\n{}\nSHELL_TAIL",
        "runner line before middle\n".repeat(400),
        "runner line after middle\n".repeat(400),
    );
    let prose = format!(
        "PROSE_HEAD\n{}\nPROSE_MIDDLE_INVARIANT_MARKER\n{}\nPROSE_TAIL",
        "analysis paragraph before middle\n".repeat(300),
        "analysis paragraph after middle\n".repeat(300),
    );

    // Single user instruction at index 0 -> removed from `rest` so the SkillContext reminder becomes row 0.
    let mut messages = vec![
        AgentMessage::user("investigate the single-turn compaction alignment"),
        AgentMessage::sourced(Source::SkillContext, "<system-reminder>\nLoaded skill context for this turn.\n</system-reminder>"),
    ];
    for i in 1..=8 {
        let id = format!("old_r{i}");
        messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "file_path": format!("src/old_{i}.rs") }))]));
        messages.push(AgentMessage::tool_text(&id, big_body(&format!("OLD_R{i}")), ToolKind::Normal));
    }
    messages.push(AgentMessage::assistant(String::new(), vec![call("sh1", "shell", json!({ "command": "cargo nextest" }))]));
    messages.push(AgentMessage::tool_text("sh1", shell_body.clone(), ToolKind::Normal));
    messages.push(AgentMessage::assistant(prose.clone(), Vec::new()));

    let rec_body_1 = big_body("RECENT_1");
    let rec_body_2 = big_body("RECENT_2");
    messages.push(AgentMessage::assistant(String::new(), vec![call("rg1", "read", json!({ "file_path": "src/recent_1.rs" }))]));
    messages.push(AgentMessage::tool_text("rg1", rec_body_1.clone(), ToolKind::Normal));
    messages.push(AgentMessage::assistant(String::new(), vec![call("rg2", "read", json!({ "file_path": "src/recent_2.rs" }))]));
    messages.push(AgentMessage::tool_text("rg2", rec_body_2.clone(), ToolKind::Normal));

    let sender = Arc::new(Scripted::answering(vec![valid_summary("aligned-ok")]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "anthropic",
        model: "claude-haiku-4-5",
        context_window: ROUTE_WINDOW,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let (step, _) = planned_handoff(SummaryMode::Session, 256_000, 1, resolver)
        .summarize(&messages, 38_400)
        .await
        .expect("first compaction with leading skill reminder must succeed");
    assert_eq!(step, RouteStep::Session);

    let sent = sender.prompts();
    assert_eq!(sent.len(), 1);
    let prompt = &sent[0];
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let mut sys = AgentMessage::user(COMPACTION_SYSTEM_PROMPT);
    sys.message.role = Role::System;
    let prompt_tokens = meter.messages(&[sys, AgentMessage::user(prompt.clone())]);
    assert!(prompt_tokens < ROUTE_WINDOW, "older reads must still trim down to the route's window (got {prompt_tokens})");
    assert!(!prompt.contains(&big_body("OLD_R1")), "the oldest read is cut");

    // Older read was trimmed rather than skipped, while shell, prose, and both newest groups stayed verbatim.
    assert!(prompt.contains("[tool call: read id=old_r1]"), "old read header must remain intact");
    assert!(prompt.contains("OLD_R1_HEAD") && prompt.contains("OLD_R1_TAIL"), "old read head/tail must remain");
    assert!(prompt.contains(&shell_body), "shell output (including middle) must stay verbatim");
    assert!(prompt.contains("SHELL_MIDDLE_INVARIANT_MARKER"), "shell middle must never be sliced");
    assert!(prompt.contains(&prose), "assistant prose (including middle) must stay verbatim");
    assert!(prompt.contains(&rec_body_1), "second-newest tool group must stay verbatim");
    assert!(prompt.contains(&rec_body_2), "newest tool group must stay verbatim");
}

// ---- Antigravity CLI (#599) fresh-replay byte fit ---------------------------------------------------------

fn acp_fresh_replay_bytes(messages: &[AgentMessage]) -> usize {
    let wire = mixdog_agent::project::project_for_wire(messages);
    mixdog_ai::providers::antigravity_cli::host::fresh_prompt_text_bytes(&wire)
}

struct RecordingArchive(Mutex<Vec<String>>);

impl RecordingArchive {
    fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    fn written(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }

    fn artifact(&self, content: &str, index: usize) -> mixdog_agent::offload::Artifact {
        let path = format!("/archive/acp-{index}.txt");
        mixdog_agent::offload::Artifact { display_path: path.clone(), path, lines: content.lines().count(), sha256: "cd".repeat(32) }
    }
}

#[async_trait]
impl mixdog_agent::offload::ArtifactStore for RecordingArchive {
    async fn persist(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
        let mut stored = self.0.lock().unwrap();
        stored.push(content.to_owned());
        let index = stored.len();
        Some(self.artifact(content, index))
    }

    async fn preview(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
        let index = self.0.lock().unwrap().len() + 1;
        Some(self.artifact(content, index))
    }
}

fn acp_planned_compactor(
    owner: &str,
    context_window: u64,
    threshold: u64,
    resolver: Arc<dyn summary_run::RouteResolver>,
    archive: Arc<dyn mixdog_agent::offload::ArtifactStore>,
    skills: Option<Arc<dyn mixdog_agent::compact::skills::CurrentSkills>>,
) -> FreshCompactor {
    use mixdog_agent::compact::compactor::{PlannedHandoff, SummaryConfig};
    use mixdog_agent::compact::summary_run::SummaryMode;
    use mixdog_protocol::ProviderId;

    let parts = Arc::new(FreshParts {
        media: Arc::new(TextOnly),
        replay_owner: ProviderId::from(owner),
        rows: Arc::new(Rows),
        archive,
        attachments: Arc::new(NoAttachments),
        redactor: Arc::new(NoRedaction),
        blobs: Arc::new(NoBlobs),
        skills,
        file_restore: None,
    });
    let handoff = PlannedHandoff {
        parts: parts.clone(),
        fork: Arc::new(ColdFork),
        resolver,
        config: SummaryConfig {
            mode: SummaryMode::Maintainer,
            reserve_tokens: 0,
            context_window,
            token_calibration: 1.0,
            conversation_threshold_tokens: (threshold > 0).then_some(threshold),
            timeout_ms: None,
        },
    };
    FreshCompactor {
        parts,
        triggers: None,
        summary: Some(Arc::new(handoff)),
        config: CompactorConfig { context_window, max_budget_tokens: context_window, ..CompactorConfig::default() },
    }
}

#[tokio::test]
async fn acp_antigravity_fresh_compaction_fits_multibyte_replay_and_preserves_mandatory_content() {
    use mixdog_agent::compact::messages::context_ack_message;
    use mixdog_agent::compact::skills::{CurrentSkill, CurrentSkillResult, CurrentSkills};
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_ai::providers::antigravity_cli::host::PROMPT_TEXT_LIMIT;

    struct KoreanSkill(String);
    #[async_trait]
    impl CurrentSkills for KoreanSkill {
        async fn resolve(&self, name: &str, _: bool) -> Result<Option<CurrentSkill>, String> {
            Ok((name == "korean-ops").then(|| CurrentSkill {
                body: self.0.clone(),
                tools: Vec::new(),
                result: Some(CurrentSkillResult { summary: "Loaded skill: korean-ops".to_owned(), native: None }),
            }))
        }
    }

    const NEON_WINDOW: u64 = 1_048_576;
    const NEON_TARGET: u64 = 157_286;

    let protected_policy = format!("<system-reminder>\nProtected policy: preserve verbatim.\n{}\n</system-reminder>", "보호규칙".repeat(1_000));
    let pending_notif = format!(
        "<task-notification>\n<task-id>job-599</task-id>\n<status>completed</status>\n<summary>배치 검증 완료</summary>\n<result>\n필수 알림 본문 {}\n</result>\n</task-notification>",
        "알림상세".repeat(1_000)
    );
    let latest_user = format!("최신 한국어 요청: 필수 본문을 보존하고 압축 후에도 150KB 이하로 맞춰 주세요.\n{}", "요청상세".repeat(1_800));
    let skill_body = format!("<skill>\n<name>korean-ops</name>\n{}\n</skill>", "스킬규칙".repeat(2_000));

    let mut messages = vec![
        system("Session rules."),
        AgentMessage::user(protected_policy.clone()),
        context_ack_message(),
        AgentMessage::user(format!("이전 작업 요청: {}", "이전맥락 ".repeat(200))),
        AgentMessage::assistant(format!("이전 작업 응답: {}", "이전결과 ".repeat(200)), Vec::new()),
        AgentMessage::user(latest_user.clone()),
        AgentMessage::sourced(Source::TaskNotification, pending_notif.clone()),
        AgentMessage::sourced(Source::Skill, skill_body.clone()),
    ];
    for i in 1..=10 {
        messages.extend(group(&format!("c{i}"), &format!("기록-{i}: {}{}", "é".repeat(5_500), "한글".repeat(400))));
    }
    let total_chars: usize = messages.iter().map(|m| m.text().chars().count()).sum();
    assert!(total_chars < PROMPT_TEXT_LIMIT, "fixture must stay below 150k Unicode chars while exceeding 150k UTF-8 bytes ({total_chars})");

    let summary_body =
        valid_summary("acp-multibyte").replace("## Critical Context\n- (none)", &format!("## Critical Context\n- 요약기록 {}", "가".repeat(7_500)));

    for active_turn in [true, false] {
        let archive = Arc::new(RecordingArchive::new());
        let sender = Arc::new(Scripted::answering(vec![summary_body.clone()]));
        let resolver = Arc::new(MapResolver(vec![RouteSpec {
            step: RouteStep::Maintainer,
            provider: "openai",
            model: "gpt-5-mini",
            context_window: 200_000,
            calibration: 1.0,
            sender: sender.clone(),
        }]));
        let compactor = acp_planned_compactor(
            mixdog_ai::providers::antigravity_cli::PROVIDER_ID,
            NEON_WINDOW,
            1,
            resolver,
            archive.clone(),
            Some(Arc::new(KoreanSkill(skill_body.clone()))),
        );
        let req = CompactRequest {
            messages: &messages,
            budget_tokens: NEON_TARGET,
            trigger: if active_turn { CompactTrigger::Reactive } else { CompactTrigger::Auto },
            require_reduction: false,
            reference_latest_attachments: active_turn,
            active_turn,
            latest_user_prefix: "",
            tail_reminder: None,
            spent: None,
        };

        let output = compactor.compact(req).await.expect("reducible ACP multibyte transcript must compact to fit");
        assert!(!output.skipped, "active_turn={active_turn}: compaction must not skip");
        assert_eq!(sender.prompts().len(), 1, "active_turn={active_turn}: OpenAI maintainer summary should run once");

        let replay_bytes = acp_fresh_replay_bytes(&output.messages);
        assert!(
            replay_bytes <= PROMPT_TEXT_LIMIT,
            "active_turn={active_turn}: compacted ACP fresh replay must fit {PROMPT_TEXT_LIMIT} UTF-8 bytes, got {replay_bytes}"
        );

        assert_eq!(output.messages[0].role(), Role::System);
        assert_eq!(output.messages[0].text(), "Session rules.");
        assert!(output.messages.iter().any(|m| m.text() == protected_policy), "active_turn={active_turn}: protected prefix must stay verbatim");
        assert!(output.messages.iter().any(|m| m.text() == latest_user), "active_turn={active_turn}: latest user request must stay verbatim");
        assert!(
            output.messages.iter().any(|m| m.source == Some(Source::TaskNotification) && m.text() == pending_notif),
            "active_turn={active_turn}: pending task notification must stay verbatim"
        );
        assert!(output.messages.iter().any(|m| m.source == Some(Source::CompactSummary)), "active_turn={active_turn}: summary must be present");
        assert!(
            output.messages.iter().any(|m| m.source == Some(Source::CompactExecutionRecovery)),
            "active_turn={active_turn}: omitted tool groups must carry an execution recovery reference"
        );
        let written = archive.written();
        assert!(!written.is_empty(), "active_turn={active_turn}: omitted execution must be archived, not silently deleted");
        for i in 1..=10 {
            let call_id = format!("c{i}");
            let marker = format!("기록-{i}:");
            let kept = output.messages.iter().any(|m| m.tool_call_id() == Some(call_id.as_str()) && m.text().contains(&marker));
            let archived = written.iter().any(|blob| blob.contains(&marker));
            assert!(kept || archived, "active_turn={active_turn}: tool group c{i} must be either kept or archived");
        }
    }
}

#[tokio::test]
async fn acp_antigravity_irreducible_mandatory_content_fails_before_summary_without_dropping_it() {
    use mixdog_agent::compact::messages::context_ack_message;
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_ai::providers::antigravity_cli::host::PROMPT_TEXT_LIMIT;

    const NEON_WINDOW: u64 = 1_048_576;
    const NEON_TARGET: u64 = 157_286;

    // Sub-case A: a single multibyte latest user request under 150k chars and 1M tokens but over 150k UTF-8 bytes.
    let huge_latest = format!("최신 한국어 요청: {}", "한".repeat(52_000));
    assert!(huge_latest.chars().count() < PROMPT_TEXT_LIMIT);
    assert!(huge_latest.len() > PROMPT_TEXT_LIMIT);
    let single_oversized = vec![
        system("Session rules."),
        AgentMessage::user(format!("이전 대화: {}", "기록 ".repeat(300))),
        AgentMessage::assistant(format!("이전 응답: {}", "완료 ".repeat(300)), Vec::new()),
        AgentMessage::user(huge_latest),
    ];

    for active_turn in [true, false] {
        let sender = Arc::new(Scripted::answering(vec![valid_summary("must-not-run")]));
        let resolver = Arc::new(MapResolver(vec![RouteSpec {
            step: RouteStep::Maintainer,
            provider: "openai",
            model: "gpt-5-mini",
            context_window: 200_000,
            calibration: 1.0,
            sender: sender.clone(),
        }]));
        let compactor =
            acp_planned_compactor(mixdog_ai::providers::antigravity_cli::PROVIDER_ID, NEON_WINDOW, 1, resolver, Arc::new(RecordingArchive::new()), None);
        let req = CompactRequest {
            messages: &single_oversized,
            budget_tokens: NEON_TARGET,
            trigger: if active_turn { CompactTrigger::Reactive } else { CompactTrigger::Auto },
            require_reduction: false,
            reference_latest_attachments: active_turn,
            active_turn,
            latest_user_prefix: "",
            tail_reminder: None,
            spent: None,
        };
        assert!(!compactor.reduces(&req).await, "active_turn={active_turn}: irreducible ACP replay must not report reduces=true");
        assert!(compactor.compact(req).await.is_err(), "active_turn={active_turn}: irreducible multibyte latest turn must fail");
        assert!(sender.prompts().is_empty(), "active_turn={active_turn}: irreducible ACP replay must fail before calling summary route");
    }

    // Sub-case B: each mandatory message fits individually, but protected prefix + pending notification + latest user exceed 150k UTF-8 bytes together.
    let protected_policy = format!("<system-reminder>\n{}\n</system-reminder>", "규".repeat(18_000));
    let pending_notif = format!(
        "<task-notification>\n<task-id>job-mandatory</task-id>\n<status>completed</status>\n<summary>완료</summary>\n<result>\n{}\n</result>\n</task-notification>",
        "알".repeat(18_000)
    );
    let latest_user = format!("요청: {}", "요".repeat(18_000));
    assert!(protected_policy.len() < PROMPT_TEXT_LIMIT && pending_notif.len() < PROMPT_TEXT_LIMIT && latest_user.len() < PROMPT_TEXT_LIMIT);
    let combined_mandatory = vec![
        system("Session rules."),
        AgentMessage::user(protected_policy),
        context_ack_message(),
        AgentMessage::user("이전 질문"),
        AgentMessage::assistant("이전 답변", Vec::new()),
        AgentMessage::user(latest_user),
        AgentMessage::sourced(Source::TaskNotification, pending_notif),
    ];

    let sender = Arc::new(Scripted::answering(vec![valid_summary("must-not-run")]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Maintainer,
        provider: "openai",
        model: "gpt-5-mini",
        context_window: 200_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let compactor =
        acp_planned_compactor(mixdog_ai::providers::antigravity_cli::PROVIDER_ID, NEON_WINDOW, 1, resolver, Arc::new(RecordingArchive::new()), None);
    let req = CompactRequest {
        messages: &combined_mandatory,
        budget_tokens: NEON_TARGET,
        trigger: CompactTrigger::Reactive,
        require_reduction: false,
        reference_latest_attachments: true,
        active_turn: true,
        latest_user_prefix: "",
        tail_reminder: None,
        spent: None,
    };
    assert!(
        compactor.compact(req).await.is_err(),
        "combined mandatory content exceeding 150KB must refuse rather than silently dropping protected prefix or pending notification"
    );
    assert!(sender.prompts().is_empty(), "combined irreducible mandatory content must fail before calling summary route");
}

#[tokio::test]
async fn acp_antigravity_resized_compactor_follows_seated_provider_for_replay_byte_limit() {
    use mixdog_agent::boundary::CompactSettings;
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::env::SeatedRoute;

    let huge_korean_latest = format!("최신 한국어 요청: {}", "한".repeat(52_000));
    let messages = vec![
        system("Session rules."),
        AgentMessage::user("이전 작업"),
        AgentMessage::assistant("이전 결과", Vec::new()),
        AgentMessage::user(huge_korean_latest.clone()),
    ];

    // Direction A: switching from openai to acp-antigravity must activate the 150KB ACP replay byte limit.
    let to_acp_sender = Arc::new(Scripted::answering(vec![valid_summary("must-not-run")]));
    let to_acp_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Maintainer,
        provider: "openai",
        model: "gpt-5-mini",
        context_window: 200_000,
        calibration: 1.0,
        sender: to_acp_sender.clone(),
    }]));
    let openai_compactor = acp_planned_compactor("openai", 1_048_576, 1, to_acp_resolver, Arc::new(RecordingArchive::new()), None);
    let acp_seated = SeatedRoute {
        header: json!({ "provider": mixdog_ai::providers::antigravity_cli::PROVIDER_ID, "model": "gemini-4-neon" }).as_object().unwrap().clone(),
        settings: CompactSettings { auto: true, context_window: Some(1_048_576), token_calibration: 1.0, ..CompactSettings::default() },
    };
    let resized_to_acp = openai_compactor.resized(&acp_seated).expect("resized compactor for acp-antigravity");
    let acp_req = CompactRequest {
        messages: &messages,
        budget_tokens: 157_286,
        trigger: CompactTrigger::Reactive,
        require_reduction: false,
        reference_latest_attachments: true,
        active_turn: true,
        latest_user_prefix: "",
        tail_reminder: None,
        spent: None,
    };
    assert!(resized_to_acp.compact(acp_req).await.is_err(), "resized acp-antigravity compactor must reject irreducible >150KB fresh replay");
    assert!(to_acp_sender.prompts().is_empty(), "resized acp-antigravity compactor must fail before calling summary route");

    // Direction B: switching from acp-antigravity to anthropic must drop the ACP 150KB byte limit.
    let to_anthropic_sender = Arc::new(Scripted::answering(vec![valid_summary("anthropic-ok")]));
    let to_anthropic_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Maintainer,
        provider: "openai",
        model: "gpt-5-mini",
        context_window: 200_000,
        calibration: 1.0,
        sender: to_anthropic_sender.clone(),
    }]));
    let acp_compactor =
        acp_planned_compactor(mixdog_ai::providers::antigravity_cli::PROVIDER_ID, 1_048_576, 1, to_anthropic_resolver, Arc::new(RecordingArchive::new()), None);
    let anthropic_seated = SeatedRoute {
        header: json!({ "provider": "anthropic", "model": "claude-opus-4-6" }).as_object().unwrap().clone(),
        settings: CompactSettings { auto: true, context_window: Some(1_000_000), token_calibration: 1.0, ..CompactSettings::default() },
    };
    let resized_to_anthropic = acp_compactor.resized(&anthropic_seated).expect("resized compactor for anthropic");
    let anthropic_req = CompactRequest {
        messages: &messages,
        budget_tokens: 150_000,
        trigger: CompactTrigger::Reactive,
        require_reduction: false,
        reference_latest_attachments: false,
        active_turn: true,
        latest_user_prefix: "",
        tail_reminder: None,
        spent: None,
    };
    let output = resized_to_anthropic.compact(anthropic_req).await.expect("resized non-ACP compactor must not enforce Antigravity's 150KB limit");
    assert!(output.messages.iter().any(|m| m.text() == huge_korean_latest), "non-ACP target must preserve the 156KB latest user turn");
}

#[tokio::test]
async fn acp_antigravity_under_threshold_preview_requires_minimum_valid_summary_headings() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_schema::{minimal_schema_summary, minimum_valid_schema_summary, summary_is_schema_valid};
    use mixdog_ai::providers::antigravity_cli::host::PROMPT_TEXT_LIMIT;

    const NEON_WINDOW: u64 = 1_048_576;
    const NEON_TARGET: u64 = 157_286;

    let min_headings = minimum_valid_schema_summary();
    assert!(summary_is_schema_valid(&min_headings));
    let concise_valid = "## Goal\n- a\n## Constraints\n- b\n## User Messages\n- c\n## Progress\n- d\n## Key Decisions\n- e\n## Next Steps\n- f\n## Critical Context\n- g\n## Relevant Files\n- h";
    assert!(summary_is_schema_valid(concise_valid));
    assert!(concise_valid.len() > min_headings.len() && concise_valid.len() < minimal_schema_summary().len());

    let older_user = format!("이전 대화: {}", "기록".repeat(2_000));
    let older_assistant = format!("이전 응답: {}", "완료".repeat(2_000));
    let build_messages = |latest: String| {
        vec![
            system("Session rules."),
            AgentMessage::user(older_user.clone()),
            AgentMessage::assistant(older_assistant.clone(), Vec::new()),
            AgentMessage::user(latest),
        ]
    };

    let base_latest = "요청: ".to_owned();
    let probe_msgs = build_messages(base_latest.clone());
    let owner = mixdog_protocol::ProviderId::from(mixdog_ai::providers::antigravity_cli::PROVIDER_ID);
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let preview_archive = PreviewArchive { session: "acp-p2".into() };
    let probe_ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &Rows, archive: &preview_archive, redactor: &NoRedaction, preview: true },
        attachments: &NoAttachments,
    };
    let header_only = fresh_context_compact_messages(
        &probe_ctx,
        &probe_msgs,
        NEON_TARGET,
        &FreshOptions {
            force: true,
            preview: true,
            preview_summary: true,
            active_turn: false,
            context_window: NEON_WINDOW,
            max_budget_tokens: NEON_WINDOW,
            ..FreshOptions::default()
        },
    )
    .await
    .expect("header-only probe fits");
    let base_header_bytes = acp_fresh_replay_bytes(&header_only.messages);
    let messages_with_headroom = |headroom: usize| {
        let pad = PROMPT_TEXT_LIMIT - headroom - base_header_bytes;
        build_messages(format!("{base_latest}{}", "x".repeat(pad)))
    };
    fn make_req(messages: &[AgentMessage]) -> CompactRequest<'_> {
        CompactRequest { budget_tokens: NEON_TARGET, trigger: CompactTrigger::Reactive, ..request(messages, true) }
    }

    // 1. Header-only fits with 80 bytes left (< 122 bytes for `\n\n` + required headings):
    // under default threshold (no forced threshold), PlannedHandoff must refuse before calling summary.
    let tight_msgs = messages_with_headroom(80);
    assert!(acp_fresh_replay_bytes(&tight_msgs) > PROMPT_TEXT_LIMIT);
    let tight_sender = Arc::new(Scripted::answering(vec![concise_valid.to_owned()]));
    let tight_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Maintainer,
        provider: "openai",
        model: "gpt-5-mini",
        context_window: 200_000,
        calibration: 1.0,
        sender: tight_sender.clone(),
    }]));
    let tight_compactor =
        acp_planned_compactor(mixdog_ai::providers::antigravity_cli::PROVIDER_ID, NEON_WINDOW, 0, tight_resolver, Arc::new(RecordingArchive::new()), None);
    assert!(!tight_compactor.summary.as_ref().unwrap().triggered(&tight_msgs).await, "fixture must stay under default threshold");
    assert!(!tight_compactor.reduces(&make_req(&tight_msgs)).await, "cannot promote when minimum valid headings overflow");
    assert!(tight_compactor.compact(make_req(&tight_msgs)).await.is_err(), "must fail cleanly when minimum valid headings cannot fit");
    assert!(tight_sender.prompts().is_empty(), "must not spend a futile summary call");

    // 2. Actual fitting case: 180 bytes left (< minimal_schema_summary's 277 bytes, >= concise_valid's 154 bytes)
    // still promotes under the default threshold and succeeds verbatim.
    let fitting_msgs = messages_with_headroom(180);
    let fit_sender = Arc::new(Scripted::answering(vec![concise_valid.to_owned()]));
    let fit_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Maintainer,
        provider: "openai",
        model: "gpt-5-mini",
        context_window: 200_000,
        calibration: 1.0,
        sender: fit_sender.clone(),
    }]));
    let fit_compactor =
        acp_planned_compactor(mixdog_ai::providers::antigravity_cli::PROVIDER_ID, NEON_WINDOW, 0, fit_resolver, Arc::new(RecordingArchive::new()), None);
    assert!(!fit_compactor.summary.as_ref().unwrap().triggered(&fitting_msgs).await, "fitting fixture must stay under default threshold");
    assert!(fit_compactor.reduces(&make_req(&fitting_msgs)).await, "actual fitting under-threshold ACP case must report reduces=true");
    let fit_out = fit_compactor.compact(make_req(&fitting_msgs)).await.expect("concise valid summary must fit");
    assert!(!fit_out.skipped);
    assert_eq!(fit_sender.prompts().len(), 1);
    assert!(acp_fresh_replay_bytes(&fit_out.messages) <= PROMPT_TEXT_LIMIT);
    assert!(fit_out.messages.iter().any(|m| m.source == Some(Source::CompactSummary) && m.text().contains(concise_valid)));

    // 3. Custom HandoffSource without a schema floor still fits in the 80-byte headroom.
    struct TinyCustomHandoff(AtomicUsize);
    #[async_trait]
    impl HandoffSource for TinyCustomHandoff {
        async fn triggered(&self, _: &[AgentMessage]) -> bool {
            false
        }
        async fn handoff(&self, _: &[AgentMessage], _: u64, _: Option<&mixdog_agent::env::SummarySpendLog>) -> Result<Handoff, CompactError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(Handoff { text: "ok".into(), usage: None, input_excludes_cache: false, summary_ms: 1.0, route: None })
        }
    }
    let custom_source = Arc::new(TinyCustomHandoff(AtomicUsize::new(0)));
    let custom_compactor = FreshCompactor {
        parts: tight_compactor.parts.clone(),
        triggers: None,
        summary: Some(Arc::clone(&custom_source) as Arc<dyn HandoffSource>),
        config: tight_compactor.config.clone(),
    };
    assert!(custom_compactor.reduces(&make_req(&tight_msgs)).await, "custom source without schema floor must still be allowed");
    let custom_out = custom_compactor.compact(make_req(&tight_msgs)).await.expect("custom source returning 'ok' must fit in 80-byte headroom");
    assert!(!custom_out.skipped);
    assert_eq!(custom_source.0.load(Ordering::SeqCst), 1);
    assert!(acp_fresh_replay_bytes(&custom_out.messages) <= PROMPT_TEXT_LIMIT);
    assert!(custom_out.messages.iter().any(|m| m.source == Some(Source::CompactSummary) && m.text().ends_with("\n\nok")));
}

#[tokio::test]
async fn acp_antigravity_retry_room_sizing_handles_tiny_tools_and_ignores_non_overflow_failures() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_ai::providers::antigravity_cli::PROVIDER_ID as ACP_ANTIGRAVITY;
    use mixdog_ai::providers::antigravity_cli::host::PROMPT_TEXT_LIMIT;

    const NEON_WINDOW: u64 = 1_048_576;
    const NEON_TARGET: u64 = 157_286;

    struct RoomFloor {
        inner: Arc<dyn HandoffSource>,
        failed_room: Arc<Mutex<Option<usize>>>,
    }
    #[async_trait]
    impl HandoffSource for RoomFloor {
        fn minimum_handoff_text(&self) -> Option<String> {
            self.inner.minimum_handoff_text()
        }
        fn acp_handoff_room_floor(&self) -> Option<usize> {
            self.failed_room.lock().unwrap().map(|room| room.saturating_add(1))
        }
        fn record_acp_handoff_overflow(&self, available_room_bytes: usize) {
            let mut slot = self.failed_room.lock().unwrap();
            *slot = Some(slot.map_or(available_room_bytes, |cur| cur.max(available_room_bytes)));
        }
        fn clear_acp_handoff_overflow(&self) {
            *self.failed_room.lock().unwrap() = None;
        }
        async fn triggered(&self, messages: &[AgentMessage]) -> bool {
            self.inner.triggered(messages).await
        }
        async fn handoff(
            &self,
            messages: &[AgentMessage],
            budget_tokens: u64,
            spent: Option<&mixdog_agent::env::SummarySpendLog>,
        ) -> Result<Handoff, CompactError> {
            self.inner.handoff(messages, budget_tokens, spent).await
        }
    }

    fn recovery(messages: &[AgentMessage]) -> CompactRequest<'_> {
        CompactRequest {
            budget_tokens: NEON_TARGET,
            trigger: CompactTrigger::Reactive,
            active_turn: true,
            reference_latest_attachments: true,
            ..request(messages, false)
        }
    }

    fn ok_summary(text: String) -> Result<SummaryResponse, SummaryFailure> {
        Ok(SummaryResponse { text, tool_call: false, stop: Some(StopReason::EndTurn), usage: None, input_excludes_cache: false, model: None })
    }

    async fn probe_header_bytes(probe_ctx: &FreshContext<'_>, probe_msgs: &[AgentMessage]) -> usize {
        let out = fresh_context_compact_messages(
            probe_ctx,
            probe_msgs,
            NEON_TARGET,
            &FreshOptions {
                force: true,
                preview: true,
                preview_summary: true,
                active_turn: true,
                context_window: NEON_WINDOW,
                max_budget_tokens: NEON_WINDOW,
                ..FreshOptions::default()
            },
        )
        .await
        .expect("header-only probe fits");
        acp_fresh_replay_bytes(&out.messages)
    }

    let concise_valid = "## Goal\n- a\n## Constraints\n- b\n## User Messages\n- c\n## Progress\n- d\n## Key Decisions\n- e\n## Next Steps\n- f\n## Critical Context\n- g\n## Relevant Files\n- h";
    let overflowing_valid = valid_summary("overflow");
    assert!(summary_is_schema_valid(concise_valid) && summary_is_schema_valid(&overflowing_valid));
    assert!(2 + concise_valid.len() <= 180 && 2 + overflowing_valid.len() > 200);

    let older_user = format!("이전 대화: {}", "기록".repeat(2_000));
    let older_assistant = format!("이전 응답: {}", "완료".repeat(2_000));
    let base_latest = "요청: ".to_owned();
    let active_tiny_tool = |latest: String| {
        vec![
            system("Session rules."),
            AgentMessage::user(older_user.clone()),
            AgentMessage::assistant(older_assistant.clone(), Vec::new()),
            AgentMessage::user(latest),
            AgentMessage::assistant("", vec![ToolCall { id: "c1".into(), name: "ok".into(), arguments: json!({}), native_type: None }]),
            AgentMessage::tool_text("c1", "ok", ToolKind::Normal),
        ]
    };
    let earlier_tiny_tool = |latest: String| {
        vec![
            system("Session rules."),
            AgentMessage::user(older_user.clone()),
            AgentMessage::assistant(older_assistant.clone(), Vec::new()),
            AgentMessage::user("ping"),
            AgentMessage::assistant("", vec![ToolCall { id: "c0".into(), name: "ok".into(), arguments: json!({}), native_type: None }]),
            AgentMessage::tool_text("c0", "ok", ToolKind::Normal),
            AgentMessage::user(latest),
        ]
    };

    let owner = mixdog_protocol::ProviderId::from(ACP_ANTIGRAVITY);
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let preview_archive = PreviewArchive { session: "acp-599-tiny-tool".into() };
    let probe_ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &Rows, archive: &preview_archive, redactor: &NoRedaction, preview: true },
        attachments: &NoAttachments,
    };

    let active_base = probe_header_bytes(&probe_ctx, &active_tiny_tool(base_latest.clone())).await;
    let active_tight = active_tiny_tool(format!("{base_latest}{}", "x".repeat(PROMPT_TEXT_LIMIT - 180 - active_base)));
    let active_improved = active_tiny_tool(format!("{base_latest}{}", "x".repeat(PROMPT_TEXT_LIMIT - 200 - active_base)));

    let earlier_base = probe_header_bytes(&probe_ctx, &earlier_tiny_tool(base_latest.clone())).await;
    let earlier_tight = earlier_tiny_tool(format!("{base_latest}{}", "x".repeat(PROMPT_TEXT_LIMIT - 180 - earlier_base)));

    let sender = Arc::new(OutcomeSender::with_outcomes(vec![
        Err(SummaryFailure::Failed("transient summary failure".into())),
        ok_summary(overflowing_valid.clone()),
        ok_summary(concise_valid.to_owned()),
        ok_summary(overflowing_valid),
    ]));
    let resolver: Arc<dyn summary_run::RouteResolver> = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Maintainer,
        provider: "openai",
        model: "gpt-5-mini",
        context_window: 200_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let failed_room = Arc::new(Mutex::new(None));
    let build_compactor = || {
        let mut compactor = acp_planned_compactor(ACP_ANTIGRAVITY, NEON_WINDOW, 0, resolver.clone(), Arc::new(RecordingArchive::new()), None);
        let inner = compactor.summary.take().expect("planned handoff");
        compactor.summary = Some(Arc::new(RoomFloor { inner, failed_room: failed_room.clone() }));
        compactor
    };

    // 1. Summary-route error before completion must not arm the room floor.
    let c0 = build_compactor();
    assert!(!c0.summary.as_ref().unwrap().triggered(&active_tight).await, "fixture stays under default 20k threshold");
    let proactive = CompactRequest { trigger: CompactTrigger::Auto, require_reduction: true, reference_latest_attachments: false, ..recovery(&active_tight) };
    assert!(!c0.reduces(&proactive).await, "wait for a wire refusal before promoting a speculative replay");
    assert!(c0.compact(recovery(&active_tight)).await.is_err());
    assert_eq!(sender.sent.lock().unwrap().len(), 1);
    assert_eq!(*failed_room.lock().unwrap(), None);

    // 2. Active-turn tiny tool: completed-handoff overflow records unarchived 180B room (not a larger recovery reminder),
    // so retrying identical history never pays again.
    let c1 = build_compactor();
    assert!(c1.reduces(&recovery(&active_tight)).await);
    assert!(c1.compact(recovery(&active_tight)).await.is_err());
    assert_eq!(sender.sent.lock().unwrap().len(), 2);
    assert_eq!(*failed_room.lock().unwrap(), Some(180));

    let c2 = build_compactor();
    assert!(!c2.reduces(&recovery(&active_tight)).await);
    assert!(c2.compact(recovery(&active_tight)).await.is_err());
    assert_eq!(sender.sent.lock().unwrap().len(), 2, "identical active tiny-tool history must not pay again");

    // Slightly more room (200B > 180B) recovers and clears the marker.
    let c3 = build_compactor();
    assert!(c3.reduces(&recovery(&active_improved)).await);
    let recovered = c3.compact(recovery(&active_improved)).await.expect("improved room recovers");
    assert!(!recovered.skipped && acp_fresh_replay_bytes(&recovered.messages) <= PROMPT_TEXT_LIMIT);
    assert_eq!(sender.sent.lock().unwrap().len(), 3);
    assert_eq!(*failed_room.lock().unwrap(), None);

    // 3. Earlier-turn tiny tool: archiving must likewise not inflate failed room; identical history pays once.
    let c4 = build_compactor();
    assert!(c4.reduces(&recovery(&earlier_tight)).await);
    assert!(c4.compact(recovery(&earlier_tight)).await.is_err());
    assert_eq!(sender.sent.lock().unwrap().len(), 4);
    assert_eq!(*failed_room.lock().unwrap(), Some(180));

    let c5 = build_compactor();
    assert!(!c5.reduces(&recovery(&earlier_tight)).await);
    assert!(c5.compact(recovery(&earlier_tight)).await.is_err());
    assert_eq!(sender.sent.lock().unwrap().len(), 4, "identical earlier tiny-tool history must not pay again");
}

#[tokio::test]
async fn acp_antigravity_under_limit_auto_clear_does_not_double_count_preview_headings_with_reserve() {
    use mixdog_agent::compact::compactor::SUMMARY_OUTPUT_TOKENS;
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_ai::providers::antigravity_cli::PROVIDER_ID as ACP_ANTIGRAVITY;
    use mixdog_ai::providers::antigravity_cli::host::PROMPT_TEXT_LIMIT;

    const NEON_WINDOW: u64 = 1_048_576;
    const NEON_TARGET: u64 = 157_286;

    let build_messages = |filler_units: usize| {
        vec![
            system("Session rules."),
            AgentMessage::user(format!("Older request: {}", "ab ".repeat(filler_units))),
            AgentMessage::assistant("Older reply: completed earlier investigation.", Vec::new()),
            AgentMessage::user("Latest short follow-up."),
        ]
    };

    let owner = mixdog_protocol::ProviderId::from(ACP_ANTIGRAVITY);
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let probe_archive = PreviewArchive { session: "acp-auto-clear-reserve".into() };
    let probe_ctx = FreshContext {
        tail: TailContext { meter: &meter, rows: &Rows, archive: &probe_archive, redactor: &NoRedaction, preview: true },
        attachments: &NoAttachments,
    };
    let probe_msgs = build_messages(10);
    let header_only = fresh_context_compact_messages(
        &probe_ctx,
        &probe_msgs,
        NEON_TARGET,
        &FreshOptions {
            force: true,
            preview: true,
            preview_summary: true,
            context_window: NEON_WINDOW,
            max_budget_tokens: NEON_WINDOW,
            ..FreshOptions::default()
        },
    )
    .await
    .expect("header-only preview fits");

    // Each `"ab "` unit is 3 ASCII bytes = 1 token under ACP's 3.0 chars/token meter.
    let reserve_boundary = meter.messages(&header_only.messages) + SUMMARY_OUTPUT_TOKENS;
    let boundary_units = 10 + (reserve_boundary - meter.messages(&probe_msgs)) as usize;
    let at_boundary = build_messages(boundary_units);
    let above_boundary = build_messages(boundary_units + 1);

    let short_summary = valid_summary("acp-reserve");
    let sender = Arc::new(Scripted::answering(vec![short_summary.clone()]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Maintainer,
        provider: "openai",
        model: "gpt-5-mini",
        context_window: 200_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let compactor = acp_planned_compactor(ACP_ANTIGRAVITY, NEON_WINDOW, 1, resolver, Arc::new(RecordingArchive::new()), None);

    fn auto_clear_req(messages: &[AgentMessage]) -> CompactRequest<'_> {
        CompactRequest { budget_tokens: NEON_TARGET, trigger: CompactTrigger::AutoClear, ..request(messages, true) }
    }

    assert!(acp_fresh_replay_bytes(&above_boundary) < PROMPT_TEXT_LIMIT);
    assert_eq!(compactor.estimate_tokens(&at_boundary), reserve_boundary);
    assert_eq!(compactor.estimate_tokens(&above_boundary), reserve_boundary + 1);
    assert!(!compactor.reduces(&auto_clear_req(&at_boundary)).await, "at exact 4096-token reserve boundary must still report reduces=false");
    assert!(
        compactor.reduces(&auto_clear_req(&above_boundary)).await,
        "1 token above header-only 4096-token reserve must not be suppressed by counting minimum headings twice"
    );

    let output = compactor.compact(auto_clear_req(&above_boundary)).await.expect("under-150KB ACP auto-clear must succeed");
    assert!(!output.skipped);
    assert_eq!(sender.prompts().len(), 1);
    assert!(compactor.estimate_tokens(&output.messages) < reserve_boundary + 1);
    assert!(acp_fresh_replay_bytes(&output.messages) <= PROMPT_TEXT_LIMIT);
    assert!(output.messages.iter().any(|m| m.source == Some(Source::CompactSummary) && m.text().contains(&short_summary)));
}
