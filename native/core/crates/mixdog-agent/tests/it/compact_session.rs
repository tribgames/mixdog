//! A session's compactor is wired as Node wires it: sized by the policy the session's settings resolve
//! to (automatic compaction on or off), the triggers armed, the summary threshold the session's.

use crate::compact_support;

use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use compact_support::NoAttachments;
use compact_support::NoBlobs;
use compact_support::NoRedaction;
use compact_support::PreviewArchive;
use compact_support::Rows;
use compact_support::replay_owner;
use mixdog_agent::boundary::CompactSettings;
use mixdog_agent::compact::compactor::FreshCompactor;
use mixdog_agent::compact::compactor::FreshParts;
use mixdog_agent::compact::compactor::SessionCompactor;
use mixdog_agent::compact::compactor::TriggerSeams;
use mixdog_agent::compact::estimate::MediaMeter;
use mixdog_agent::compact::estimate::PartMeter;
use mixdog_agent::compact::summary_run::ForkRequest;
use mixdog_agent::compact::summary_run::ForkSource;
use mixdog_agent::compact::summary_run::RouteResolver;
use mixdog_agent::compact::summary_run::RouteStep;
use mixdog_agent::compact::summary_run::SummaryCall;
use mixdog_agent::compact::summary_run::SummaryFailure;
use mixdog_agent::compact::summary_run::SummaryMode;
use mixdog_agent::compact::summary_run::SummaryResponse;
use mixdog_agent::compact::summary_run::SummaryRoute;
use mixdog_agent::compact::summary_run::SummarySender;
use mixdog_agent::compact::triggers::ToolMediaMeter;
use mixdog_agent::env::CompactError;
use mixdog_agent::env::CompactRequest;
use mixdog_agent::env::CompactTrigger;
use mixdog_agent::env::Compactor;
use mixdog_agent::message::AgentMessage;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;

struct TextOnly;
impl MediaMeter for TextOnly {
    fn part(&self, part: &ContentPart) -> PartMeter {
        panic!("media part in a text-only session: {part:?}")
    }
}

/// Every tool result carries 30 MB of images: the request-media trigger arms.
struct HeavyMedia;
impl ToolMediaMeter for HeavyMedia {
    fn bytes(&self, _: &Content, _: bool) -> u64 {
        30_000_000
    }
    fn count(&self, _: &Content, _: bool) -> u64 {
        1
    }
}

struct Cold;
#[async_trait]
impl ForkSource for Cold {
    fn warm(&self) -> bool {
        false
    }
    fn request(&self) -> Option<ForkRequest> {
        None
    }
    async fn send(&self, _: &SummaryRoute) -> Result<SummaryResponse, SummaryFailure> {
        panic!("a cold session forks nothing")
    }
}

/// No route is available; the steps asked for are recorded.
#[derive(Default)]
struct Asked(Mutex<Vec<RouteStep>>);
#[async_trait]
impl RouteResolver for Asked {
    async fn resolve(&self, step: RouteStep) -> Result<Option<SummaryRoute>, SummaryFailure> {
        self.0.lock().unwrap().push(step);
        Ok(None)
    }
}

/// A summary request that never answers.
struct Stalled;
#[async_trait]
impl SummarySender for Stalled {
    async fn send(&self, _: &str, _: &str, _: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
        std::future::pending::<Result<SummaryResponse, SummaryFailure>>().await
    }
}

/// Every step is the conversation's own route, whose summary request never answers.
struct StalledRoute;
#[async_trait]
impl RouteResolver for StalledRoute {
    async fn resolve(&self, step: RouteStep) -> Result<Option<SummaryRoute>, SummaryFailure> {
        Ok(Some(SummaryRoute {
            step,
            provider_name: "p".into(),
            model: "m".into(),
            context_window: 200_000,
            model_window: 200_000,
            calibration: 1.0,
            fast: false,
            effort: None,
            sender: Arc::new(Stalled),
        }))
    }
}

fn settings(window: Option<u64>) -> CompactSettings {
    CompactSettings {
        auto: false,
        context_window: window,
        request_reserve_tokens: 1_200,
        configured_reserve_tokens: 800,
        token_calibration: 1.25,
        ..CompactSettings::default()
    }
}

fn session(settings: CompactSettings, threshold: Option<u64>, resolver: Arc<Asked>) -> SessionCompactor {
    SessionCompactor {
        settings,
        parts: Arc::new(FreshParts {
            media: Arc::new(TextOnly),
            replay_owner: replay_owner(),
            rows: Arc::new(Rows),
            archive: Arc::new(PreviewArchive { session: "sess_test".into() }),
            attachments: Arc::new(NoAttachments),
            redactor: Arc::new(NoRedaction),
            blobs: Arc::new(NoBlobs),
            skills: None,
            file_restore: None,
        }),
        triggers: TriggerSeams { tool_media: Arc::new(HeavyMedia), native_pdf: false },
        fork: Arc::new(Cold),
        resolver,
        summary_mode: SummaryMode::Session,
        conversation_threshold_tokens: threshold,
    }
}

fn conversation() -> Vec<AgentMessage> {
    (0..6)
        .flat_map(|n| {
            [
                AgentMessage::user(format!("question {n} {}", "word ".repeat(200))),
                AgentMessage::assistant(format!("answer {n} {}", "word ".repeat(200)), Vec::new()),
            ]
        })
        .collect()
}

fn request(messages: &[AgentMessage]) -> CompactRequest<'_> {
    CompactRequest {
        messages,
        budget_tokens: 4_000,
        trigger: CompactTrigger::Auto,
        require_reduction: false,
        reference_latest_attachments: false,
        active_turn: true,
        latest_user_prefix: "",
        tail_reminder: None,
        spent: None,
    }
}

#[test]
fn a_session_without_a_boundary_has_no_compactor() {
    assert!(FreshCompactor::for_session(session(settings(None), None, Arc::default())).is_none());
}

#[test]
fn the_compactor_is_sized_by_the_policy_even_with_automatic_compaction_off() {
    let compactor = FreshCompactor::for_session(session(settings(Some(200_000)), None, Arc::default())).expect("a compactor");
    assert_eq!(compactor.config.reserve_tokens, 2_000, "request reserve plus the operator's headroom");
    assert_eq!(compactor.config.context_window, 200_000);
    assert_eq!(compactor.config.max_budget_tokens, 160_000, "floor(200000 / 1.25)");
    assert_eq!(compactor.config.handoff_token_cap, None);
}

#[test]
fn an_explicit_boundary_below_the_window_is_the_context_the_hard_budget_is_cut_from() {
    let compactor = FreshCompactor::for_session(session(
        CompactSettings { explicit_boundary: Some(100_000), token_calibration: 1.0, ..settings(Some(200_000)) },
        None,
        Arc::default(),
    ))
    .expect("a compactor");
    assert_eq!(compactor.config.context_window, 200_000);
    assert_eq!(compactor.config.max_budget_tokens, 200_000);
}

#[test]
fn the_session_arms_the_request_media_trigger() {
    let compactor = FreshCompactor::for_session(session(settings(Some(200_000)), None, Arc::default())).expect("a compactor");
    let result = AgentMessage::tool_result("c1", Content::Text("shot".into()), mixdog_agent::message::ToolKind::Normal);
    assert!(compactor.request_media(&[result]));
}

#[tokio::test]
async fn a_conversation_over_the_sessions_threshold_is_summarized_on_its_plan() {
    let asked = Arc::new(Asked::default());
    let compactor = FreshCompactor::for_session(session(settings(Some(200_000)), Some(1), asked.clone())).expect("a compactor");
    let messages = conversation();
    let error = compactor.compact(request(&messages)).await.err().expect("no route is available");
    assert!(matches!(error, CompactError::Failed(ref m) if m == "compact summary route unavailable"), "{error:?}");
    assert_eq!(*asked.0.lock().unwrap(), vec![RouteStep::Session], "mode self: the conversation's own model only");
}

/// `handoffTimeoutMs` (`summarySendOpts`' `combinedSignal`): a summary request past the session's deadline fails the
/// compaction with the reason `AbortSignal.timeout` aborts with, on the route it ran on; it does not wait for the provider.
#[tokio::test]
async fn a_summary_past_the_sessions_deadline_fails_the_compaction() {
    let timed = CompactSettings { handoff_timeout_ms: Some(20), ..settings(Some(200_000)) };
    let compactor =
        FreshCompactor::for_session(SessionCompactor { resolver: Arc::new(StalledRoute), ..session(timed, Some(1), Arc::default()) }).expect("a compactor");
    let messages = conversation();
    let error = compactor.compact(request(&messages)).await.err().expect("the summary never answers");
    assert!(matches!(error, CompactError::RouteFailed(ref m, _) if m == "The operation was aborted due to timeout"), "{error:?}");
}

/// A summary written in the background is swapped in at the trigger: it stands for the messages before its anchor, the
/// messages since are kept verbatim after it, and no summary request is sent.
#[tokio::test]
async fn the_swap_lays_the_held_summary_before_the_verbatim_tail() {
    let asked = Arc::new(Asked::default());
    let compactor = FreshCompactor::for_session(session(settings(Some(200_000)), Some(1), asked.clone())).expect("a compactor");
    let messages = conversation();
    let prepared = mixdog_agent::compact::prep::PreparedSummary { text: "HELD SUMMARY of questions 0-3".into(), summary_ms: 1.0, route: None, anchor: 8 };
    let output = compactor.compact_prepared(request(&messages), &prepared).await.expect("the held summary is swapped in");
    assert!(!output.skipped);
    assert!(asked.0.lock().unwrap().is_empty(), "the swap asks for no summary route");
    let texts: Vec<String> = output.messages.iter().map(|m| format!("{:?}", m.message)).collect();
    assert!(texts.iter().any(|t| t.contains("HELD SUMMARY of questions 0-3")), "{texts:#?}");
    let tail: Vec<String> = messages[8..].iter().map(|m| format!("{:?}", m.message)).collect();
    let at = texts.iter().position(|t| *t == tail[0]).expect("the tail is kept verbatim");
    assert_eq!(texts[at..at + tail.len()], tail[..], "the messages since the anchor follow in order");
    assert!(texts.iter().position(|t| t.contains("HELD SUMMARY")).is_some_and(|summary| summary < at), "the summary comes before the tail");
}

fn signed(id: &str) -> AgentMessage {
    let call = mixdog_core_api::domain::provider::ToolCall {
        id: id.to_owned(),
        name: "read".to_owned(),
        arguments: serde_json::json!({ "path": id }),
        native_type: None,
    };
    let mut step = AgentMessage::assistant(String::new(), vec![call]);
    step.message.thinking_blocks = Some(serde_json::json!([{ "type": "thinking", "thinking": "t", "signature": "sig" }]));
    step
}

fn result(id: &str) -> AgentMessage {
    AgentMessage::tool_result(id, Content::Text("ok".into()), mixdog_agent::message::ToolKind::Normal)
}

fn continuations(messages: &[AgentMessage]) -> usize {
    messages.iter().filter(|m| m.source == Some(mixdog_agent::message::Source::ActiveTurnContinuation)).count()
}

/// The held summary over `messages[..anchor]` swapped in, inside a turn or between turns.
async fn swapped(messages: &[AgentMessage], anchor: usize, active_turn: bool) -> Vec<AgentMessage> {
    let prepared = mixdog_agent::compact::prep::PreparedSummary { text: "HELD SUMMARY".into(), summary_ms: 1.0, route: None, anchor };
    let compactor = FreshCompactor::for_session(session(settings(Some(200_000)), Some(1), Arc::default())).expect("a compactor");
    let output = compactor.compact_prepared(CompactRequest { active_turn, ..request(messages) }, &prepared).await.expect("the held summary is swapped in");
    assert!(!output.skipped);
    assert!(output.messages.iter().all(|m| m.message.thinking_blocks.is_none()), "the unbound thinking is dropped");
    output.messages
}

/// Regression (live): the summary was held from the request that ended on a task notification; the turn went on with
/// signed tool rounds before the swap. The swap ends the round, and the request ends on one continuation turn (a model
/// without prefill refuses one ending on the assistant's ack).
#[tokio::test]
async fn a_swap_mid_tool_round_ends_the_request_on_a_user_turn() {
    let mut messages = conversation();
    messages.extend([
        AgentMessage::user("go".to_owned()),
        signed("a"),
        result("a"),
        AgentMessage::user("<task-notification>\n<status>completed</status>\n</task-notification>".to_owned()),
    ]);
    let anchor = messages.len();
    messages.extend([signed("b"), result("b"), signed("c"), result("c")]);
    let out = swapped(&messages, anchor, true).await;
    assert_eq!(continuations(&out), 1, "{out:#?}");
    assert_eq!(out.last().and_then(|m| m.source.clone()), Some(mixdog_agent::message::Source::ActiveTurnContinuation), "{out:#?}");
}

/// A summary held from a request that ended on a tool result, inside the round the turn goes on with: the round is ended
/// once, after the verbatim steps, and only there is the turn continued.
#[tokio::test]
async fn a_swap_anchored_inside_the_round_continues_the_turn_once_at_its_end() {
    let mut messages = conversation();
    messages.extend([AgentMessage::user("go".to_owned()), signed("a"), result("a")]);
    let anchor = messages.len();
    messages.extend([signed("b"), result("b")]);
    let out = swapped(&messages, anchor, true).await;
    assert_eq!(continuations(&out), 1, "{out:#?}");
    assert_eq!(out.last().and_then(|m| m.source.clone()), Some(mixdog_agent::message::Source::ActiveTurnContinuation), "{out:#?}");
    let b = out.iter().position(|m| m.tool_calls().iter().any(|c| c.id == "b")).expect("step b is kept");
    assert_eq!(out[b - 1].tool_call_id(), Some("a"), "nothing is put between result a and step b: {out:#?}");
}

/// Between turns (a manual pass, or an idle transcript a stopped turn left on a signed round) the user's own prompt
/// follows: the round is ended with no active-turn continuation.
#[tokio::test]
async fn a_swap_between_turns_ends_the_round_without_a_continuation() {
    let mut messages = conversation();
    messages.extend([AgentMessage::user("go".to_owned()), signed("a"), result("a")]);
    let anchor = messages.len() - 2;
    let out = swapped(&messages, anchor, false).await;
    assert_eq!(continuations(&out), 0, "{out:#?}");
    assert!(out.last().is_some_and(|m| m.role() == mixdog_core_api::domain::provider::Role::Assistant && m.text() == "."), "the round is ended: {out:#?}");
}

#[tokio::test]
async fn a_conversation_under_the_threshold_is_rebuilt_by_rules_alone() {
    let asked = Arc::new(Asked::default());
    let compactor = FreshCompactor::for_session(session(settings(Some(200_000)), Some(10_000_000), asked.clone())).expect("a compactor");
    let messages = conversation();
    compactor.compact(request(&messages)).await.expect("rules-only compaction");
    assert!(asked.0.lock().unwrap().is_empty());
}

/// `runHandoffCompaction` (a manual pass between turns) passes no `activeTurn`: a finished conversation that fits comes back
/// as it is, with no active-turn continuation, so Node reports "nothing to compact"; a pass inside a turn gets the continuation.
#[tokio::test]
async fn only_a_pass_inside_a_turn_adds_the_active_turn_continuation() {
    let compactor = FreshCompactor::for_session(session(settings(Some(200_000)), Some(10_000_000), Arc::default())).expect("a compactor");
    let messages = vec![AgentMessage::user("is the code accepted?".to_owned()), AgentMessage::assistant("Yes.".to_owned(), Vec::new())];
    let between = compactor.compact(CompactRequest { active_turn: false, ..request(&messages) }).await.expect("between turns");
    assert_eq!(between.messages.len(), messages.len(), "{:?}", between.messages);
    let inside = compactor.compact(request(&messages)).await.expect("inside a turn");
    assert_eq!(inside.messages.len(), messages.len() + 1);
    assert_eq!(inside.messages.last().and_then(|m| m.source.clone()), Some(mixdog_agent::message::Source::ActiveTurnContinuation));
}

/// One request and `rounds` tool rounds, each with this reasoning and this result.
fn tool_work(rounds: usize, reasoning: &str, result: &str) -> Vec<AgentMessage> {
    let mut messages = vec![AgentMessage::user("inspect the crate".to_owned())];
    for id in (0..rounds).map(|n| format!("r{n}")) {
        let mut step = signed(&id);
        step.message.thinking_blocks = Some(serde_json::json!([{ "type": "thinking", "thinking": reasoning, "signature": "sig" }]));
        messages.push(step);
        messages.push(AgentMessage::tool_text(&id, result.to_owned(), mixdog_agent::message::ToolKind::Normal));
    }
    messages
}

/// About 1,200 tokens.
fn page() -> String {
    "let finding_line = 42;\n".repeat(200)
}

/// Regression (live): agents that read files up to 500,000 tokens with hardly a word of dialogue were compacted without a
/// summary, because the threshold measured each call at its first few hundred characters.
#[tokio::test]
async fn a_pass_that_drops_much_tool_work_or_reasoning_is_summarized() {
    let page = page();
    for (reasoning, result) in [("t", page.as_str()), (page.as_str(), "ok")] {
        let asked = Arc::new(Asked::default());
        let compactor = FreshCompactor::for_session(session(settings(Some(200_000)), None, asked.clone())).expect("a compactor");
        let messages = tool_work(40, reasoning, result);
        assert!(compactor.reduces(&request(&messages)).await);
        let error = compactor.compact(request(&messages)).await.err().expect("no route is available");
        assert!(matches!(error, CompactError::Failed(ref m) if m == "compact summary route unavailable"), "{error:?}");
        assert_eq!(*asked.0.lock().unwrap(), vec![RouteStep::Session]);
    }
}

/// The tail keeps four rounds whole; of twelve it leaves out five, less than the threshold (5% of the window).
#[tokio::test]
async fn a_pass_that_drops_little_tool_work_asks_no_model() {
    for (rounds, drops) in [(4, false), (12, true)] {
        let asked = Arc::new(Asked::default());
        let compactor = FreshCompactor::for_session(session(settings(Some(200_000)), None, asked.clone())).expect("a compactor");
        let messages = tool_work(rounds, "t", &page());
        let output = compactor.compact(request(&messages)).await.expect("rules-only compaction");
        assert!(asked.0.lock().unwrap().is_empty(), "{rounds} rounds");
        let kept = output.messages.iter().filter(|m| m.tool_call_id().is_some()).count();
        assert_eq!(kept < rounds, drops, "{kept} of {rounds} rounds kept");
    }
}

/// Regression: the rounds a pass keeps lose their signed reasoning after the tail is built, and only what the tail left out
/// was counted: tens of thousands of tokens of reasoning went unsummarized.
#[tokio::test]
async fn reasoning_lost_from_the_rounds_a_pass_keeps_is_counted() {
    let asked = Arc::new(Asked::default());
    let compactor = FreshCompactor::for_session(session(settings(Some(1_000_000)), None, asked.clone())).expect("a compactor");
    let messages = tool_work(12, &page().repeat(3), "ok");
    let error = compactor.compact(CompactRequest { budget_tokens: 150_000, ..request(&messages) }).await.err().expect("no route is available");
    assert!(matches!(error, CompactError::Failed(ref m) if m == "compact summary route unavailable"), "{error:?}");
    assert_eq!(*asked.0.lock().unwrap(), vec![RouteStep::Session]);
}

/// Regression: a manual pass (threshold 1) over a reply that carries no text asked for a summary of nothing, and failed.
#[tokio::test]
async fn a_conversation_with_nothing_to_summarize_is_rebuilt_by_rules_alone() {
    let mut only_thinking = signed("a");
    only_thinking.message.tool_calls.clear();
    for reply in [AgentMessage::assistant(String::new(), Vec::new()), only_thinking] {
        let asked = Arc::new(Asked::default());
        let compactor = FreshCompactor::for_session(session(settings(Some(200_000)), Some(1), asked.clone())).expect("a compactor");
        let messages = vec![AgentMessage::user("is the code accepted?".to_owned()), reply];
        compactor.compact(CompactRequest { active_turn: false, ..request(&messages) }).await.expect("rules-only compaction");
        assert!(asked.0.lock().unwrap().is_empty());
    }
}

#[tokio::test]
async fn acp_auto_clear_enforces_completed_handoff_room_floor_without_blocking_manual_or_adding_continuation() {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use mixdog_agent::compact::compactor::{CompactorConfig, Handoff, HandoffSource};
    use mixdog_agent::compact::summary_schema::minimum_valid_schema_summary;
    use mixdog_agent::env::SummarySpendLog;
    use mixdog_agent::message::Source;
    use mixdog_agent::project::project_for_wire;
    use mixdog_ai::providers::antigravity_cli::PROVIDER_ID as ACP_ANTIGRAVITY;
    use mixdog_ai::providers::antigravity_cli::host::{PROMPT_TEXT_LIMIT, fresh_prompt_text_bytes};
    use mixdog_protocol::ProviderId;

    struct TrackedHandoff {
        triggered: bool,
        replies: Arc<Mutex<VecDeque<String>>>,
        calls: Arc<AtomicUsize>,
        failed_room: Arc<Mutex<Option<usize>>>,
    }

    #[async_trait]
    impl HandoffSource for TrackedHandoff {
        fn minimum_handoff_text(&self) -> Option<String> {
            Some(minimum_valid_schema_summary())
        }

        fn acp_handoff_room_floor(&self) -> Option<usize> {
            self.failed_room.lock().unwrap().map(|room| room.saturating_add(1))
        }

        fn record_acp_handoff_overflow(&self, available_room_bytes: usize) {
            let mut slot = self.failed_room.lock().unwrap();
            *slot = Some(slot.map_or(available_room_bytes, |prev| prev.max(available_room_bytes)));
        }

        fn clear_acp_handoff_overflow(&self) {
            *self.failed_room.lock().unwrap() = None;
        }

        fn triggered(&self, _: u64) -> bool {
            self.triggered
        }

        async fn handoff(&self, _messages: &[AgentMessage], _budget_tokens: u64, _spent: Option<&SummarySpendLog>) -> Result<Handoff, CompactError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let text = self.replies.lock().unwrap().pop_front().expect("scripted handoff reply");
            Ok(Handoff { text, usage: None, input_excludes_cache: false, summary_ms: 1.0, route: None })
        }
    }

    let concise_valid = "## Goal\n- a\n## Constraints\n- b\n## User Messages\n- c\n## Progress\n- d\n## Key Decisions\n- e\n## Next Steps\n- f\n## Critical Context\n- g\n## Relevant Files\n- h";
    let overflowing_valid = format!("{concise_valid}\n- {}", "y".repeat(300));
    let replies = Arc::new(Mutex::new(VecDeque::new()));
    let calls = Arc::new(AtomicUsize::new(0));
    let failed_room = Arc::new(Mutex::new(None));

    let build = |owner: &str, triggered: bool| FreshCompactor {
        parts: Arc::new(FreshParts {
            media: Arc::new(TextOnly),
            replay_owner: ProviderId::from(owner),
            rows: Arc::new(Rows),
            archive: Arc::new(PreviewArchive { session: "sess_acp_auto_clear".into() }),
            attachments: Arc::new(NoAttachments),
            redactor: Arc::new(NoRedaction),
            blobs: Arc::new(NoBlobs),
            skills: None,
            file_restore: None,
        }),
        triggers: None,
        summary: Some(Arc::new(TrackedHandoff { triggered, replies: replies.clone(), calls: calls.clone(), failed_room: failed_room.clone() })),
        config: CompactorConfig { context_window: 1_048_576, max_budget_tokens: 1_048_576, ..CompactorConfig::default() },
    };
    fn make_req(messages: &[AgentMessage], trigger: CompactTrigger, require_reduction: bool) -> CompactRequest<'_> {
        CompactRequest {
            messages,
            budget_tokens: 157_286,
            trigger,
            require_reduction,
            reference_latest_attachments: false,
            active_turn: false,
            latest_user_prefix: "",
            tail_reminder: None,
            spent: None,
        }
    }

    let older_user = format!("이전 대화: {}", "기록".repeat(2_000));
    let older_assistant = format!("이전 응답: {}", "완료".repeat(2_000));
    let base_latest = "요청: ".to_owned();
    let probe_msgs =
        vec![AgentMessage::user(older_user.clone()), AgentMessage::assistant(older_assistant.clone(), Vec::new()), AgentMessage::user(base_latest.clone())];
    replies.lock().unwrap().push_back(concise_valid.to_owned());
    let probe_out = build(ACP_ANTIGRAVITY, true).compact(make_req(&probe_msgs, CompactTrigger::Auto, false)).await.expect("probe fits");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let base_header_bytes = fresh_prompt_text_bytes(&project_for_wire(&probe_out.messages)) - (2 + concise_valid.len());
    calls.store(0, Ordering::SeqCst);

    let tight_msgs = |headroom: usize| {
        vec![
            AgentMessage::user(older_user.clone()),
            AgentMessage::assistant(older_assistant.clone(), Vec::new()),
            AgentMessage::user(format!("{base_latest}{}", "x".repeat(PROMPT_TEXT_LIMIT - headroom - base_header_bytes))),
        ]
    };
    let tight_180 = tight_msgs(180);
    let tighter_140 = tight_msgs(140);
    let improved_200 = tight_msgs(200);

    // First idle auto-clear pays for one overflowing summary and records the exact 180-byte available room.
    replies.lock().unwrap().push_back(overflowing_valid.clone());
    let c1 = build(ACP_ANTIGRAVITY, true);
    assert!(c1.reduces(&make_req(&tight_180, CompactTrigger::AutoClear, true)).await);
    assert!(c1.compact(make_req(&tight_180, CompactTrigger::AutoClear, true)).await.is_err());
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(*failed_room.lock().unwrap(), Some(180));

    // Repeated idle auto-clear skips / rejects before summary while room has not improved.
    for triggered in [true, false] {
        for msgs in [&tight_180, &tighter_140] {
            let c = build(ACP_ANTIGRAVITY, triggered);
            assert!(!c.reduces(&make_req(msgs, CompactTrigger::AutoClear, true)).await);
            assert!(c.compact(make_req(msgs, CompactTrigger::AutoClear, false)).await.is_err());
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1, "idle auto-clear must not repeat expensive failed ACP summaries");

    // Non-ACP providers are unaffected by the ACP handoff room floor.
    replies.lock().unwrap().push_back(overflowing_valid);
    let non_acp = build("anthropic", true).compact(make_req(&tight_180, CompactTrigger::AutoClear, true)).await.expect("non-ACP provider unaffected");
    assert!(!non_acp.skipped);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(non_acp.messages.iter().all(|m| m.source != Some(Source::ActiveTurnContinuation)));

    // True manual /compact stays allowed on equally tight history, adds no continuation text, and clears the marker.
    *failed_room.lock().unwrap() = Some(180);
    replies.lock().unwrap().push_back(concise_valid.to_owned());
    let c_manual = build(ACP_ANTIGRAVITY, true);
    assert!(c_manual.reduces(&make_req(&tight_180, CompactTrigger::Auto, true)).await);
    let manual_out = c_manual.compact(make_req(&tight_180, CompactTrigger::Auto, false)).await.expect("manual /compact stays allowed");
    assert!(!manual_out.skipped);
    assert!(fresh_prompt_text_bytes(&project_for_wire(&manual_out.messages)) <= PROMPT_TEXT_LIMIT);
    assert!(manual_out.messages.iter().all(|m| m.source != Some(Source::ActiveTurnContinuation)));
    assert_eq!(calls.load(Ordering::SeqCst), 3);
    assert_eq!(*failed_room.lock().unwrap(), None);

    // Idle auto-clear recovers once available room improves (> 180B) without adding continuation text.
    *failed_room.lock().unwrap() = Some(180);
    replies.lock().unwrap().push_back(concise_valid.to_owned());
    let c_improved = build(ACP_ANTIGRAVITY, false);
    assert!(c_improved.reduces(&make_req(&improved_200, CompactTrigger::AutoClear, true)).await);
    let improved_out = c_improved.compact(make_req(&improved_200, CompactTrigger::AutoClear, true)).await.expect("improved room recovers");
    assert!(!improved_out.skipped);
    assert!(fresh_prompt_text_bytes(&project_for_wire(&improved_out.messages)) <= PROMPT_TEXT_LIMIT);
    assert!(improved_out.messages.iter().all(|m| m.source != Some(Source::ActiveTurnContinuation)));
    assert_eq!(calls.load(Ordering::SeqCst), 4);
    assert_eq!(*failed_room.lock().unwrap(), None);
}
