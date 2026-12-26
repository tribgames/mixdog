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

/// A step whose result is a command's, which a compaction quotes.
fn ran(id: &str, result: &str) -> [AgentMessage; 2] {
    [
        AgentMessage::assistant(String::new(), vec![call(id, "shell", json!({ "command": format!("run {id}") }))]),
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

mod acp_antigravity;
mod attachments;
mod chain;
mod commit;
mod compactor;
mod images;
mod isolated_summary;
mod kept_and_dropped;
mod pressure;
mod summary_calls;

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
        summary_tokens: 6_000,
        fast: false,
        active_request: None,
        call_timeout: None,
    }
}

fn dialogue() -> Vec<AgentMessage> {
    vec![AgentMessage::user("fix the parser in src/lib.rs"), AgentMessage::assistant("working on it", Vec::new()), AgentMessage::user("now run the tests")]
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
            model_window: 200_000,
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
        summary_tokens: 6_000,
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
            model_window: 200_000,
            calibration: 1.0,
            fast: false,
            effort: None,
            sender,
        }))
    }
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

struct Writes {
    text: String,
    delay_ms: u64,
}

#[async_trait]
impl HandoffSource for Writes {
    fn triggered(&self, _: u64) -> bool {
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

struct LinkedToolSkill(Mutex<Vec<String>>);

#[async_trait]
impl mixdog_agent::compact::skills::CurrentSkills for LinkedToolSkill {
    async fn resolve(&self, _: &str, _: bool) -> Result<Option<mixdog_agent::compact::skills::CurrentSkill>, String> {
        use mixdog_agent::compact::skills::{CurrentSkill, CurrentSkillResult};
        Ok(Some(CurrentSkill {
            body: "<skill>\n<name>alpha</name>\nUse the linked tool.\n</skill>".to_owned(),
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

static NULL: Value = Value::Null;

fn status<'a>(session: &'a Header, messages: &'a [AgentMessage], meter: &'a MessageMeter<'a>, signer: &'a TranscriptSigner<'a>) -> StatusInput<'a> {
    StatusInput {
        session,
        route: Route { provider: "openai", model: "m", context_window: Value::Null, model_window: None },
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

fn rows_of(messages: &[AgentMessage]) -> Vec<Value> {
    use mixdog_agent::compact::execution_tail::MessageRows;
    messages.iter().map(|m| Rows.row(m)).collect()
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
            model_window: r.context_window,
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
            sizes: Default::default(),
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
            sizes: Default::default(),
        },
    };
    FreshCompactor {
        parts,
        triggers: None,
        summary: Some(Arc::new(handoff)),
        config: CompactorConfig { context_window, max_budget_tokens: context_window, ..CompactorConfig::default() },
    }
}
