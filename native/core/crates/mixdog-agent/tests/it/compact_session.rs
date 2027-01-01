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
            recaps: None,
            ids: None,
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

/// A warm fork whose summary request never answers.
struct StalledFork;
#[async_trait]
impl ForkSource for StalledFork {
    fn warm(&self) -> bool {
        true
    }
    fn request(&self) -> Option<ForkRequest> {
        Some(ForkRequest { provider_name: "p".into(), model: "m".into(), prompt_tokens: 1_000, shared_prefix_messages: 1, cache_strategy: None })
    }
    async fn send(&self, _: &SummaryRoute) -> Result<SummaryResponse, SummaryFailure> {
        std::future::pending().await
    }
}

/// The limit is on the whole call, the fork's and the isolated request's alike: 10 minutes where the session states none, and a
/// stated one, shorter or longer, wins.
#[tokio::test(start_paused = true)]
async fn a_summary_has_ten_minutes_unless_the_session_states_a_limit() {
    let messages = conversation();
    for (stated, seconds) in [(None, 600), (Some(90_000), 90), (Some(900_000), 900)] {
        for fork in [Arc::new(Cold) as Arc<dyn ForkSource>, Arc::new(StalledFork)] {
            let warm = fork.warm();
            let timed = CompactSettings { handoff_timeout_ms: stated, ..settings(Some(200_000)) };
            let parts = SessionCompactor { resolver: Arc::new(StalledRoute), fork, ..session(timed, Some(1), Arc::default()) };
            let compactor = FreshCompactor::for_session(parts).expect("a compactor");
            let started = tokio::time::Instant::now();
            let error = compactor.compact(request(&messages)).await.err().expect("the summary never answers");
            assert!(matches!(error, CompactError::RouteFailed(..)), "{error:?}");
            assert_eq!(started.elapsed().as_secs(), seconds, "stated={stated:?} fork={warm}");
        }
    }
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
    let prepared = mixdog_agent::compact::prep::PreparedSummary {
        note: Some(mixdog_agent::compact::prep::HeldNote { text: "HELD SUMMARY".into(), anchor, route: None }),
        history: None,
        summary_ms: 1.0,
    };
    let compactor = FreshCompactor::for_session(session(settings(Some(200_000)), Some(1), Arc::default())).expect("a compactor");
    // No route writes the history beside it.
    let request = CompactRequest { active_turn, trigger: CompactTrigger::Reactive, ..request(messages) };
    let output = compactor.compact_prepared(request, &prepared).await.expect("the held summary is swapped in");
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

#[tokio::test]
async fn a_conversation_under_the_threshold_is_rebuilt_by_rules_alone() {
    let asked = Arc::new(Asked::default());
    let compactor = FreshCompactor::for_session(session(settings(Some(200_000)), Some(10_000_000), asked.clone())).expect("a compactor");
    let messages = conversation();
    compactor.compact(request(&messages)).await.expect("rules-only compaction");
    assert!(asked.0.lock().unwrap().is_empty());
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
