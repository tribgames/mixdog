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
use mixdog_agent::compact::compactor::CompactorConfig;
use mixdog_agent::compact::compactor::FreshCompactor;
use mixdog_agent::compact::compactor::FreshParts;
use mixdog_agent::compact::compactor::Handoff;
use mixdog_agent::compact::compactor::HandoffSource;
use mixdog_agent::compact::compactor::Work;
use mixdog_agent::compact::estimate::MessageMeter;
use mixdog_agent::compact::execution_tail::TailContext;
use mixdog_agent::compact::fresh::AttachmentSeam;
use mixdog_agent::compact::fresh::Beside;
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
use mixdog_agent::compact::kept::Kept;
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
use mixdog_agent::compact::summary_run;
use mixdog_agent::compact::summary_run::SummaryCall;
use mixdog_agent::compact::summary_run::SummaryFailure;
use mixdog_agent::compact::summary_run::SummaryResponse;
use mixdog_agent::compact::summary_run::SummarySender;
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

/// What a pass writes: the note `text` over a conversation whose text all stays.
fn noted(text: &str) -> Kept {
    Kept { note: text.to_owned(), ..Kept::default() }
}

/// A pass by rules, or beside a note alone.
fn options(note: &str) -> FreshOptions {
    let beside = (!note.is_empty()).then(|| Beside { kept: noted(note), results: 10, ..Beside::default() });
    FreshOptions { force: true, context_window: 100_000, beside, ..FreshOptions::default() }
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
mod combined;
mod commit;
mod compactor;
mod images;
mod kept_and_dropped;
mod pressure;
mod restore;
mod too_large;
mod written;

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

struct Writes {
    text: String,
    delay_ms: u64,
}

#[async_trait]
impl HandoffSource for Writes {
    fn triggered(&self, _: u64) -> bool {
        !self.text.is_empty()
    }
    async fn write(&self, _: Work<'_>) -> Result<Handoff, CompactError> {
        mixdog_rt::time::sleep(std::time::Duration::from_millis(self.delay_ms)).await;
        let usage = Usage { input_tokens: 10, output_tokens: 5, ..Usage::default() };
        Ok(Handoff { kept: noted(&self.text), failed: false, covers: None, usage: Some(usage), input_excludes_cache: false, summary_ms: 33.0, route: None })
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
            recaps: None,
            ids: None,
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

fn acp_fresh_replay_bytes(messages: &[AgentMessage]) -> usize {
    let wire = mixdog_agent::project::project_for_wire(messages);
    mixdog_ai::providers::antigravity_cli::host::fresh_prompt_text_bytes(&wire)
}

/// Each content once, as the store that names a file by its hash.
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
        let index = stored.iter().position(|held| held == content).unwrap_or_else(|| {
            stored.push(content.to_owned());
            stored.len() - 1
        });
        Some(self.artifact(content, index + 1))
    }

    async fn preview(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
        let stored = self.0.lock().unwrap();
        let index = stored.iter().position(|held| held == content).unwrap_or(stored.len());
        Some(self.artifact(content, index + 1))
    }
}

/// What a model is asked to write in a compaction.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Piece {
    Recap,
    Merge,
    Note,
    Condense,
    /// The note and the addition in one.
    Both,
}

type Answer = Result<String, SummaryFailure>;
type Answers = Box<dyn Fn(Piece, &str) -> Answer + Send + Sync>;

/// The model behind every route: what it is sent, on which route's model, and what it answers after `ms`.
struct Model {
    answers: Answers,
    ms: u64,
    sent: Mutex<Vec<(Piece, String, String)>>,
    /// The requests out now, and the most there were at once.
    out: Mutex<(usize, usize)>,
}

/// The recap of a stretch as a good model writes one: its first words, a tenth of the rest, and the last.
fn short_recap(prompt: &str) -> String {
    let told = prompt.split_once("Messages:\n\n").map_or(prompt, |(_, rest)| rest);
    let told = told.split_once("\n\n(End of the messages.").map_or(told, |(own, _)| own);
    let words: Vec<&str> = told.split_whitespace().collect();
    let kept: Vec<&str> = words.iter().take(3).chain(words.iter().skip(3).step_by(10)).chain(words.last()).copied().collect();
    format!("key|fact\nrecap of {}", kept.join(" "))
}

fn merged(history: &str, changes: &[&str]) -> String {
    format!("HISTORY:\n{history}\nRULES:\n{}\nEND", changes.join("\n"))
}

/// The units a condensing is sent, and how many of them it may name.
fn to_condense(prompt: &str) -> (Vec<&str>, usize) {
    let (asked, units) = prompt.split_once("\n\nHISTORY UNITS:\n").expect("a history");
    let units = units.split("\n\nThe answer was cut off.").next().unwrap();
    let stays: usize = asked.split_once("Units from [").unwrap().1.split_once(']').unwrap().0.parse().expect("a number");
    (units.lines().map(|line| line.split_once("] ").expect("a numbered unit").1).collect(), stays - 1)
}

fn usual(piece: Piece, prompt: &str) -> Answer {
    Ok(match piece {
        Piece::Recap => short_recap(prompt),
        Piece::Merge => merged("what was merged", &[]),
        Piece::Note => "what was found out".to_owned(),
        Piece::Condense => format!("DROP: 1-{}\nEND", to_condense(prompt).1),
        Piece::Both => "I would rather not".to_owned(),
    })
}

impl Model {
    fn new(ms: u64, answers: impl Fn(Piece, &str) -> Answer + Send + Sync + 'static) -> Arc<Self> {
        Arc::new(Self { answers: Box::new(answers), ms, sent: Mutex::default(), out: Mutex::default() })
    }

    fn asked(&self, piece: Piece) -> Vec<String> {
        self.sent.lock().unwrap().iter().filter(|(sent, ..)| *sent == piece).map(|(_, prompt, _)| prompt.clone()).collect()
    }

    async fn answer(&self, piece: Piece, prompt: &str, model: &str) -> Result<SummaryResponse, SummaryFailure> {
        struct Out<'a>(&'a Mutex<(usize, usize)>);
        impl Drop for Out<'_> {
            fn drop(&mut self) {
                self.0.lock().unwrap().0 -= 1;
            }
        }
        self.sent.lock().unwrap().push((piece, prompt.to_owned(), model.to_owned()));
        {
            let mut out = self.out.lock().unwrap();
            out.0 += 1;
            out.1 = out.1.max(out.0);
        }
        let _out = Out(&self.out);
        if self.ms > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(self.ms)).await;
        }
        let text = (self.answers)(piece, prompt)?;
        // A reply marked so was cut off by the output limit.
        let (text, stop) = match text.strip_suffix("<cut>") {
            Some(text) => (text.to_owned(), StopReason::MaxTokens),
            None => (text, StopReason::EndTurn),
        };
        let usage = Some(Usage { input_tokens: 100, output_tokens: 10, ..Usage::default() });
        Ok(SummaryResponse { text, tool_call: false, stop: Some(stop), usage, input_excludes_cache: false, model: None })
    }
}

#[async_trait]
impl SummarySender for Model {
    async fn send(&self, system: &str, prompt: &str, call: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
        let piece = match system {
            _ if system.starts_with("# Role: cycle1-agent") => Piece::Recap,
            _ if prompt.starts_with("The history below is split into numbered units") => Piece::Condense,
            _ if system.starts_with("You maintain the running summary") => Piece::Merge,
            _ => Piece::Note,
        };
        self.answer(piece, prompt, &call.model).await
    }
}

/// The session's saved request, warm or not, answered by the model of the routes.
struct Fork(Arc<Model>, bool);

#[async_trait]
impl summary_run::ForkSource for Fork {
    fn warm(&self) -> bool {
        self.1
    }
    fn request(&self) -> Option<summary_run::ForkRequest> {
        let request = || summary_run::ForkRequest {
            provider_name: "p".into(),
            model: "own".into(),
            prompt_tokens: 10,
            shared_prefix_messages: 1,
            cache_strategy: Some(json!({ "messages": "1h" })),
        };
        self.1.then(request)
    }
    async fn send(&self, _: &summary_run::SummaryRoute) -> Result<SummaryResponse, SummaryFailure> {
        self.0.answer(Piece::Note, "forked", "fork").await
    }
}

/// Every step a route of its own, of a model with `window` tokens.
struct Routes(Arc<Model>, u64);

#[async_trait]
impl summary_run::RouteResolver for Routes {
    async fn resolve(&self, step: summary_run::RouteStep) -> Result<Option<summary_run::SummaryRoute>, SummaryFailure> {
        let model = match step {
            summary_run::RouteStep::Session => "own",
            summary_run::RouteStep::Maintainer => "maintainer",
            summary_run::RouteStep::Lighter => "lighter",
        };
        Ok(Some(summary_run::SummaryRoute {
            step,
            provider_name: "p".into(),
            model: model.into(),
            context_window: self.1,
            model_window: self.1,
            calibration: 1.0,
            fast: false,
            effort: None,
            sender: self.0.clone(),
        }))
    }
}

/// A session's compactor on a route of `owner` with a window of `window`, everything it has written by `model`.
fn writing(model: &Arc<Model>, owner: &str, window: u64, warm: bool) -> FreshCompactor {
    use mixdog_agent::boundary::CompactSettings;
    use mixdog_agent::compact::compactor::{SessionCompactor, TriggerSeams};
    struct NoToolMedia;
    impl mixdog_agent::compact::triggers::ToolMediaMeter for NoToolMedia {
        fn bytes(&self, _: &Content, _: bool) -> u64 {
            0
        }
        fn count(&self, _: &Content, _: bool) -> u64 {
            0
        }
    }
    let session = SessionCompactor {
        settings: CompactSettings { context_window: Some(window), token_calibration: 1.0, ..CompactSettings::default() },
        parts: Arc::new(FreshParts {
            media: Arc::new(TextOnly),
            replay_owner: mixdog_protocol::ProviderId::from(owner),
            rows: Arc::new(Rows),
            archive: Arc::new(RecordingArchive::new()),
            attachments: Arc::new(NoAttachments),
            redactor: Arc::new(NoRedaction),
            blobs: Arc::new(NoBlobs),
            skills: None,
            file_restore: None,
            recaps: None,
            ids: None,
        }),
        triggers: TriggerSeams { tool_media: Arc::new(NoToolMedia), native_pdf: false },
        fork: Arc::new(Fork(model.clone(), warm)),
        resolver: Arc::new(Routes(model.clone(), 200_000)),
        summary_mode: summary_run::SummaryMode::Smart,
        conversation_threshold_tokens: Some(1),
    };
    Arc::into_inner(FreshCompactor::for_session(session).expect("a window")).expect("not shared yet")
}

fn parts(compactor: &mut FreshCompactor) -> &mut FreshParts {
    Arc::get_mut(&mut compactor.parts).expect("held by the compactor alone")
}

fn summary_of(messages: &[AgentMessage]) -> &AgentMessage {
    messages.iter().find(|m| m.source == Some(Source::CompactSummary)).expect("a summary")
}

/// `messages` as the store gives them back.
fn stored(messages: &[AgentMessage]) -> Vec<AgentMessage> {
    use mixdog_agent::message_row::{message_of, row_of};
    messages.iter().map(|m| message_of(&row_of(m)).expect("the row decodes")).collect()
}
