//! The runner against a fake agent: a real process that speaks the protocol over its stdio,
//! started through the process manager. No test needs an agent's own CLI or the network.

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_acp::agents::AccountEvent;
use mixdog_acp::agents::Agents;
use mixdog_acp::agents::AgentsParts;
use mixdog_acp::agents::Readiness;
use mixdog_acp::agents::Refusal;
use mixdog_acp::agents::Refusals;
use mixdog_acp::files::TextFiles;
use mixdog_acp::mcp::SessionTools;
use mixdog_acp::preset::AgentPreset;
use mixdog_acp::preset::BuildSource;
use mixdog_acp::preset::Command;
use mixdog_acp::preset::Distribution;
use mixdog_acp::preset::Location;
use mixdog_acp::routes::AgentRouteFacts;
use mixdog_acp::routes::AgentRouteWriter;
use mixdog_acp::runs::Attachments;
use mixdog_acp::runs::Conversation;
use mixdog_acp::runs::SESSION_KEY;
use mixdog_acp::runs::Stored;
use mixdog_acp::runs::TurnRequest;
use mixdog_acp::runs::WAKE_TEXT;
use mixdog_acp::surface::CallMark;
use mixdog_acp::surface::CompactEvent;
use mixdog_acp::surface::TurnSurface;
use mixdog_acp::surface::TurnUsage;
use mixdog_acp::turn::Ask;
use mixdog_acp::turn::TurnContext;
use mixdog_acp::turn::TurnEnd;
use mixdog_agent::agent_tool::board::JobBoard;
use mixdog_agent::agent_tool::board::JobOwner;
use mixdog_agent::agent_tool::board::NewJob;
use mixdog_agent::env::CompactStatus;
use mixdog_agent::env::GateAsk;
use mixdog_agent::env::GateCall;
use mixdog_agent::env::GateDecision;
use mixdog_agent::env::ToolGate;
use mixdog_agent::env::ToolHooks;
use mixdog_agent::handed::HandedCalls;
use mixdog_agent::handed::HandedParts;
use mixdog_agent::tools::ToolEnv;
use mixdog_agent::tools::ToolSet;
use mixdog_core_api::domain::approval::ApprovalAsk;
use mixdog_core_api::domain::approval::ApprovalGate;
use mixdog_core_api::domain::approval::ApprovalKind;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::login::LoginFailure;
use mixdog_core_api::domain::login::LoginInput;
use mixdog_core_api::domain::login::LoginSession;
use mixdog_core_api::domain::login::LoginState;
use mixdog_core_api::domain::mock::MockFileService;
use mixdog_core_api::domain::mock::MockProgress;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::domain::provider::ToolDefinition;
use mixdog_core_api::domain::tool::FollowUpMessage;
use mixdog_core_api::domain::tool::SurfaceKind;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolIo;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolOutput;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_core_domains::domains::ai_admin::chain::RouteFacts;
use mixdog_core_ports::ports::route::Route;
use mixdog_core_ports::ports::route_facts::{AgentAnswer, AgentAskError, RouteSender};
use mixdog_core_ports::ports::route_write::RouteWriter;
use mixdog_core_session::session::ItemCommit;
use mixdog_core_session::session::run::RunError;
use mixdog_protocol::ApprovalResolution;
use mixdog_protocol::ItemId;
use mixdog_protocol::ThreadId;
use mixdog_protocol::ThreadItem;
use mixdog_protocol::TurnId;
use mixdog_store::schema::record::HeaderChange;
use mixdog_tools::exec::AgentTasks;
use mixdog_tools::exec::ExecConfig;
use mixdog_tools::exec::ExecRuntime;
use mixdog_tools::exec::ExtSyntax;
use mixdog_tools::exec::FixedShell;
use mixdog_tools::exec::IoLanes;
use mixdog_tools::exec::OsPromptElevation;
use mixdog_tools::exec::TaskNotifier;
use mixdog_tools::exec::TaskTool;
use mixdog_tools::exec::WakeHub;
use mixdog_tools::orch::bridge::CallResolution;
use mixdog_tools::orch::bridge::CallTool;
use mixdog_tools::orch::bridge::CatalogView;
use mixdog_tools::orch::bridge::LoadTool;
use mixdog_tools::orch::bridge::ToolDispatcher;
use mixdog_tools::orch::bridge::ToolDoc;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncBufReadExt;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Debug)]
enum Event {
    Started(ThreadItem),
    Delta(String),
    Settled,
    ReasoningDelta(String),
    ReasoningDone(String),
    Commit(ItemCommit),
    Notice(String),
    Usage(TurnUsage),
    /// The agent's report of its context, made while the turn ran.
    Context(TurnUsage),
    Header(HeaderChange),
    /// A step of the turn the spinner was told of.
    Mark(CallMark),
    /// A stage the spinner was told of.
    Stage(String),
    /// A compaction pass's marker.
    Compact(CompactStatus),
    /// A progress record of what the turn streamed.
    Draft(Value),
}

/// Where the agents' refusals are kept: what a restart of the app finds again.
#[derive(Default)]
struct Kept(Mutex<HashMap<String, String>>, Mutex<mixdog_acp::agents::Windows>);

#[async_trait]
impl Refusals for Kept {
    async fn read(&self) -> HashMap<String, String> {
        self.0.lock().unwrap().clone()
    }

    async fn keep(&self, refusals: HashMap<String, String>) {
        *self.0.lock().unwrap() = refusals;
    }

    async fn read_windows(&self) -> mixdog_acp::agents::Windows {
        self.1.lock().unwrap().clone()
    }

    async fn keep_windows(&self, windows: mixdog_acp::agents::Windows) {
        *self.1.lock().unwrap() = windows;
    }
}

/// What the turns of a world are served with besides the agent.
#[derive(Clone, Default)]
struct Turns {
    /// The summary the session's compaction makes of the conversation before the turn: none for a session that holds
    /// none, the reason for one that cannot be made.
    summary: Option<Result<&'static str, &'static str>>,
    /// Optional structured handoff returned by `hand_over`/`compact`; overrides `summary` when `Some`.
    handoff: Option<mixdog_agent::compact::fresh::Handoff>,
    /// Optional override summary returned by `compact_mid_turn`; falls back to `summary` when `None`.
    mid_turn_summary: Option<Result<&'static str, &'static str>>,
    /// Optional structured handoff returned by `compact_mid_turn`; overrides `mid_turn_summary`/`handoff`/`summary` when `Some`.
    mid_turn_handoff: Option<mixdog_agent::compact::fresh::Handoff>,
    /// The session's tools, each call run by the loop's own execution of one.
    calls: Option<Arc<HandedCalls>>,
    /// The agent's context reached the session's compaction trigger.
    due: Option<mixdog_acp::runs::Due>,
    /// Enables Mixdog automatic compaction policy (returning `effective_window` as the policy trigger unless `auto_trigger` overrides it).
    auto_compact: bool,
    /// Explicit policy auto-compaction trigger override.
    auto_trigger: Option<u64>,
    /// Persisted context tokens from the previous turn's header.
    last_context_tokens: Option<u64>,
    /// Persisted context window from the previous turn's header.
    context_window: Option<u64>,
    /// The window the user selected for the session, below the agent's own.
    selected_window: Option<u64>,
    /// The turn is stopped with this token while the summary is being made, which then never comes.
    stops_summary: Option<CancellationToken>,
    /// The turn is stopped with this token while `compact_mid_turn` is running, which then never comes.
    stops_mid_turn_summary: Option<CancellationToken>,
    /// The turn is stopped with this token as the attachment `stop` is read for the prompt, before the prompt is sent.
    stops_sending: Option<CancellationToken>,
    /// Hook invoked while resolving an attachment reference (e.g. to simulate a concurrent `stop_submissions`).
    on_attachment_read: Option<Arc<dyn Fn(&str) + Send + Sync>>,
    /// Gate that holds reading the `"slow"` attachment reference until notified.
    hold_attachment: Option<Arc<Notify>>,
    /// Optional counter incremented each time `Conversation::hand_over` runs.
    hand_over_calls: Option<Arc<AtomicUsize>>,
    /// Optional counter incremented each time `Conversation::compact_mid_turn` runs.
    mid_turn_compacts: Option<Arc<AtomicUsize>>,
    /// Optional progress watch sender passed into `TurnContext::progress`.
    progress: Option<tokio::sync::watch::Sender<mixdog_core_run::run_host::progress::RunProgress>>,
    /// Extra attachment reference -> filesystem path mappings for attachment read tests.
    extra_paths: HashMap<String, String>,
    /// Images persisted via `Attachments::keep_image`, in order.
    kept_images: Arc<Mutex<Vec<mixdog_acp::runs::ShownImage>>>,
    /// Mixdog's prompt as a summary the turn stores rebuilds it, which the next turn is asked with.
    rebuilt: Option<&'static str>,
    /// Optional error returned by `rebuilt_prompt` when rebuilding the system prompt fails after compaction.
    rebuilt_error: Option<&'static str>,
    /// Whether the conversation holds a standing stored summary not yet delivered to any agent session.
    undelivered_summary: bool,
    /// The folder the turn is served in; `None` serves it in the world's.
    cwd: Option<AbsPath>,
    /// The session's folder as it stands now, which a workspace move during the turn changed.
    live_cwd: Option<AbsPath>,
    /// What storing a summary does besides: the fold of the prompt it takes.
    on_summary: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Turns {
    fn summarized(&self) {
        if let Some(fold) = &self.on_summary {
            fold();
        }
    }
}

#[async_trait]
impl Conversation for Turns {
    async fn hand_over(&self) -> Result<Option<mixdog_agent::compact::fresh::Handoff>, String> {
        if let Some(calls) = &self.hand_over_calls {
            calls.fetch_add(1, Ordering::SeqCst);
        }
        if let Some(stop) = &self.stops_summary {
            stop.cancel();
            std::future::pending::<()>().await;
        }
        if let Some(handoff) = &self.handoff {
            self.summarized();
            return Ok(Some(handoff.clone()));
        }
        if matches!(self.summary, Some(Ok(_))) {
            self.summarized();
        }
        self.summary.map(|summary| summary.map(mixdog_agent::compact::fresh::Handoff::from_text).map_err(str::to_owned)).transpose()
    }

    fn hand_over_summarizes(&self) -> bool {
        self.handoff.is_some() || self.summary.is_some() || self.stops_summary.is_some()
    }

    fn compaction_due(&self) -> Option<mixdog_acp::runs::Due> {
        self.due
    }

    fn auto_compaction_trigger(&self, effective_window: u64) -> Option<u64> {
        if let Some(trigger) = self.auto_trigger {
            return Some(trigger);
        }
        self.auto_compact.then_some(effective_window)
    }

    async fn compact_mid_turn(&self, _effective_window: Option<u64>) -> Result<Option<mixdog_agent::compact::fresh::Handoff>, String> {
        if let Some(calls) = &self.mid_turn_compacts {
            calls.fetch_add(1, Ordering::SeqCst);
        }
        if let Some(stop) = &self.stops_mid_turn_summary {
            stop.cancel();
            std::future::pending::<()>().await;
        }
        if let Some(handoff) = self.mid_turn_handoff.as_ref().or(self.handoff.as_ref()) {
            self.summarized();
            return Ok(Some(handoff.clone()));
        }
        let summary = self.mid_turn_summary.or(self.summary);
        if matches!(summary, Some(Ok(_))) {
            self.summarized();
        }
        summary.map(|summary| summary.map(mixdog_agent::compact::fresh::Handoff::from_text).map_err(str::to_owned)).transpose()
    }

    fn has_undelivered_summary(&self) -> bool {
        self.undelivered_summary
    }

    fn rebuilt_prompt(&self) -> Result<Option<Option<String>>, String> {
        if let Some(error) = self.rebuilt_error {
            return Err(error.to_owned());
        }
        Ok(self.rebuilt.map(|rebuilt| Some(rebuilt.to_owned())))
    }

    fn live_cwd(&self) -> Option<AbsPath> {
        self.live_cwd.clone()
    }
}

/// The folder the stored attachments of a test's session are kept in.
const ATTACHMENTS: &str = "C:\\data dir\\blobs";

#[async_trait]
impl Attachments for Turns {
    async fn bytes(&self, reference: &str) -> Option<Vec<u8>> {
        if let Some(hook) = &self.on_attachment_read {
            hook(reference);
        }
        match reference {
            "stored" => Some(b"png".to_vec()),
            "note" => Some(b"# Notes\nplover".to_vec()),
            "paste" => Some("padding ".repeat(400).into_bytes()),
            // No text: a PDF's bytes.
            "paper" => Some(b"%PDF-1.4\n\xff\xfe\x00".to_vec()),
            "stop" => {
                if let Some(stop) = &self.stops_sending {
                    stop.cancel();
                }
                Some(b"stop".to_vec())
            }
            "slow" => {
                if let Some(gate) = &self.hold_attachment {
                    gate.notified().await;
                }
                Some(b"slow attachment body".to_vec())
            }
            _ => None,
        }
    }

    fn path(&self, reference: &str) -> Option<String> {
        if let Some(path) = self.extra_paths.get(reference) {
            return Some(path.clone());
        }
        matches!(reference, "note" | "paper").then(|| format!("{ATTACHMENTS}\\{reference}"))
    }

    async fn keep_image(&self, image: mixdog_acp::runs::ShownImage) -> Option<mixdog_acp::runs::KeptImage> {
        let mut kept = self.kept_images.lock().unwrap();
        let n = kept.len() + 1;
        kept.push(image);
        Some(mixdog_acp::runs::KeptImage { asset_id: format!("asset-{n}"), path: Some(format!("/media/asset-{n}.png")) })
    }
}

#[derive(Default)]
struct Recorded {
    /// The session does not take a row that makes a tool call: its commit fails.
    refuses_calls: AtomicBool,
    /// The session refuses terminal assistant text rows (simulating a disk/store write failure during `Reply::close`).
    refuses_assistant_text: AtomicBool,
    events: Mutex<Vec<Event>>,
    asks: Mutex<Vec<ApprovalAsk>>,
    /// The answers the next approvals get; none left answers as a session with no approval surface.
    answers: Mutex<VecDeque<ApprovalResolution>>,
    /// An approval's card stays open: nobody answers it.
    holds_asks: AtomicBool,
    /// Optional one-shot gate that pauses `approve` until the test sends a resolution.
    approve_gate: Mutex<Option<tokio::sync::oneshot::Receiver<ApprovalResolution>>>,
    /// How many held approval futures were dropped (simulating held_requests.rs CancelGuard).
    dropped_asks: std::sync::atomic::AtomicUsize,
    /// The calls gone on in the background that ended, by id, as the approvals heard of each.
    released: Mutex<Vec<String>>,
    /// Detached user-input calls whose provisional tool row was settled with a final result body before release.
    settled: Mutex<Vec<(String, String, Value)>>,
    /// The turn's own surface refuses a call's result row and stops the turn with this token; the closing one takes it.
    stops_at_result: Mutex<Option<CancellationToken>>,
    /// The clock a commit and a text delta each move on: by `.1` and `.2` ms.
    takes: Mutex<Option<(Arc<std::sync::atomic::AtomicI64>, i64, i64)>>,
    /// Item ids committed via `TurnSurface::commit_final`.
    final_commits: Mutex<Vec<ItemId>>,
    /// Coded notices emitted via `TurnSurface::coded_notice`, with their English fallback text.
    coded_notices: Mutex<Vec<(String, mixdog_agent::env::NoticePayload)>>,
    /// Cancels `.1` the first time `TurnSurface::stage` reports `.0`.
    stops_on_stage: Mutex<Option<(&'static str, CancellationToken)>>,
    changed: Notify,
}

/// A surface that records what a turn reports; `.1` is the surface a stopped turn is closed on.
#[derive(Clone, Default)]
struct Surface(Arc<Recorded>, bool);

impl Surface {
    /// Each row the surface commits takes `commit_ms` of `clock`, and each text delta `delta_ms`.
    fn takes(&self, clock: &Arc<std::sync::atomic::AtomicI64>, commit_ms: i64, delta_ms: i64) {
        *self.0.takes.lock().unwrap() = Some((clock.clone(), commit_ms, delta_ms));
    }

    fn take(&self, of: impl Fn(&(Arc<std::sync::atomic::AtomicI64>, i64, i64)) -> i64) {
        if let Some(takes) = self.0.takes.lock().unwrap().as_ref() {
            takes.0.fetch_add(of(takes), Ordering::SeqCst);
        }
    }

    /// The usage the turn reported.
    fn usage(&self) -> TurnUsage {
        self.events().into_iter().find_map(|event| if let Event::Usage(usage) = event { Some(usage) } else { None }).expect("the turn's usage")
    }

    fn record(&self, event: Event) -> Result<(), RunError> {
        self.0.events.lock().unwrap().push(event);
        self.0.changed.notify_waiters();
        Ok(())
    }

    fn events(&self) -> Vec<Event> {
        self.0.events.lock().unwrap().clone()
    }

    /// The committed rows' bodies, in order.
    fn rows(&self) -> Vec<Value> {
        self.events()
            .into_iter()
            .filter_map(|event| match event {
                Event::Commit(item) => Some(item.body),
                _ => None,
            })
            .collect()
    }

    /// The text the turn streamed, deltas joined.
    fn streamed(&self) -> String {
        self.events()
            .into_iter()
            .filter_map(|event| match event {
                Event::Delta(text) => Some(text),
                _ => None,
            })
            .collect()
    }

    /// The notices the turn showed.
    fn notices(&self) -> Vec<String> {
        self.events()
            .into_iter()
            .filter_map(|event| match event {
                Event::Notice(text) => Some(text),
                _ => None,
            })
            .collect()
    }

    /// The coded notices the turn showed (`(fallback_text, payload)`).
    fn coded_notices(&self) -> Vec<(String, mixdog_agent::env::NoticePayload)> {
        self.0.coded_notices.lock().unwrap().clone()
    }

    /// The header changes the turn saved.
    fn headers(&self) -> Vec<HeaderChange> {
        self.events()
            .into_iter()
            .filter_map(|event| match event {
                Event::Header(change) => Some(change),
                _ => None,
            })
            .collect()
    }

    async fn until(&self, seen: impl Fn(&[Event]) -> bool) {
        loop {
            let changed = self.0.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if seen(&self.events()) {
                return;
            }
            changed.await;
        }
    }

    /// Until the turn has asked for an approval on its card.
    async fn until_asked(&self) {
        loop {
            let changed = self.0.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if !self.0.asks.lock().unwrap().is_empty() {
                return;
            }
            changed.await;
        }
    }

    /// Until the turn has told the agent's report that its context holds `used` tokens.
    async fn until_context(&self, used: u64) {
        let told =
            |events: &[Event]| events.iter().any(|event| matches!(event, Event::Context(usage) if usage.context.is_some_and(|context| context.used == used)));
        within("the turn's telling of the agent's context report", self.until(told)).await;
    }
}

#[async_trait]
impl TurnSurface for Surface {
    async fn item_started(&self, item: ThreadItem) -> Result<(), RunError> {
        self.record(Event::Started(item))
    }

    async fn delta(&self, _item: ItemId, text: String) -> Result<(), RunError> {
        self.take(|takes| takes.2);
        self.record(Event::Delta(text))
    }

    async fn text_settled(&self, _item: ItemId) -> Result<(), RunError> {
        self.record(Event::Settled)
    }

    async fn reasoning_delta(&self, _item: ItemId, text: String) -> Result<(), RunError> {
        self.record(Event::ReasoningDelta(text))
    }

    async fn reasoning_completed(&self, _item: ItemId, text: String) -> Result<(), RunError> {
        self.record(Event::ReasoningDone(text))
    }

    async fn commit(&self, item: ItemCommit) -> Result<(), RunError> {
        if self.0.refuses_calls.load(Ordering::SeqCst) && item.body["toolCalls"].as_array().is_some_and(|calls| !calls.is_empty()) {
            return Err(RunError::Closed);
        }
        if self.0.refuses_assistant_text.load(Ordering::SeqCst)
            && item.role.as_deref() == Some("assistant")
            && item.body["toolCalls"].as_array().is_none_or(Vec::is_empty)
        {
            return Err(RunError::Closed);
        }
        if !self.1
            && item.role.as_deref() == Some("tool")
            && let Some(stop) = self.0.stops_at_result.lock().unwrap().clone()
        {
            stop.cancel();
            return Err(RunError::Closed);
        }
        self.take(|takes| takes.1);
        self.record(Event::Commit(item))
    }

    async fn commit_final(&self, item: ItemCommit) -> Result<(), RunError> {
        self.0.final_commits.lock().unwrap().push(item.iid.clone());
        self.commit(item).await
    }

    async fn notice(&self, text: String, _warn: bool) -> Result<(), RunError> {
        self.record(Event::Notice(text))
    }

    async fn coded_notice(&self, text: String, warn: bool, payload: mixdog_agent::env::NoticePayload) -> Result<(), RunError> {
        self.0.coded_notices.lock().unwrap().push((text.clone(), payload));
        self.notice(text, warn).await
    }

    async fn usage(&self, usage: TurnUsage) -> Result<(), RunError> {
        self.record(Event::Usage(usage))
    }

    async fn context_update(&self, usage: TurnUsage) -> Result<(), RunError> {
        self.record(Event::Context(usage))
    }

    async fn draft(&self, body: Value) -> Result<(), RunError> {
        self.record(Event::Draft(body))
    }

    async fn save_header(&self, change: HeaderChange) -> Result<(), RunError> {
        self.record(Event::Header(change))
    }

    async fn call_mark(&self, mark: CallMark) -> Result<(), RunError> {
        self.record(Event::Mark(mark))
    }

    async fn stage(&self, stage: &str) -> Result<(), RunError> {
        let stop = {
            let mut slot = self.0.stops_on_stage.lock().unwrap();
            if slot.as_ref().is_some_and(|(target, _)| *target == stage) { slot.take().map(|(_, token)| token) } else { None }
        };
        if let Some(stop) = stop {
            stop.cancel();
        }
        self.record(Event::Stage(stage.to_owned()))
    }

    async fn compact_event(&self, event: CompactEvent) -> Result<(), RunError> {
        self.record(Event::Compact(event.status))
    }

    async fn approve(&self, ask: ApprovalAsk) -> ApprovalResolution {
        struct DropCount(Arc<Recorded>);
        impl Drop for DropCount {
            fn drop(&mut self) {
                self.0.dropped_asks.fetch_add(1, Ordering::SeqCst);
            }
        }
        self.0.asks.lock().unwrap().push(ask);
        self.0.changed.notify_waiters();
        let gate = self.0.approve_gate.lock().unwrap().take();
        if let Some(gate) = gate {
            return gate.await.unwrap_or(ApprovalResolution::Unavailable { at: 0 });
        }
        if self.0.holds_asks.load(Ordering::SeqCst) {
            let _guard = DropCount(self.0.clone());
            return std::future::pending().await;
        }
        self.0.answers.lock().unwrap().pop_front().unwrap_or(ApprovalResolution::Unavailable { at: 0 })
    }

    fn call_epoch(&self) -> u64 {
        0
    }

    fn closing(&self) -> Arc<dyn TurnSurface> {
        Arc::new(Self(self.0.clone(), true))
    }
}

/// The files of the machine the test runs on; `.0` are the places that were opened.
struct Files(Arc<Mutex<Vec<std::path::PathBuf>>>);

#[async_trait]
#[allow(clippy::disallowed_methods, reason = "a test's own files")]
impl TextFiles for Files {
    async fn read(&self, path: AbsPath) -> Result<String, String> {
        self.0.lock().unwrap().push(path.as_path().to_path_buf());
        std::fs::read_to_string(path.as_path()).map_err(|error| error.to_string())
    }

    async fn read_bytes(&self, path: AbsPath, offset: u64, len: u64) -> Result<Vec<u8>, String> {
        self.0.lock().unwrap().push(path.as_path().to_path_buf());
        let bytes = std::fs::read(path.as_path()).map_err(|error| error.to_string())?;
        let start = (offset as usize).min(bytes.len());
        let end = start.saturating_add(len as usize).min(bytes.len());
        Ok(bytes[start..end].to_vec())
    }

    async fn resolved(&self, path: AbsPath) -> Result<AbsPath, String> {
        let resolved = std::fs::canonicalize(path.as_path()).map_err(|error| error.to_string())?;
        AbsPath::new(resolved).ok_or_else(|| "not absolute".to_owned())
    }

    // The agent definitions and the servers' temporary folders are made and removed as the core makes and removes them.
    async fn create(&self, path: AbsPath, text: String) -> Result<(), String> {
        service_files().create(path, text).await
    }

    async fn create_bytes(&self, path: AbsPath, bytes: Vec<u8>) -> Result<(), String> {
        service_files().create_bytes(path, bytes).await
    }

    async fn make_folder(&self, path: AbsPath) -> Result<(), String> {
        service_files().make_folder(path).await
    }

    async fn remove_folder(&self, path: AbsPath) -> Result<(), String> {
        service_files().remove_folder(path).await
    }

    async fn folders(&self, path: AbsPath) -> Result<Vec<String>, String> {
        service_files().folders(path).await
    }

    // The builds, homes and kept answers of the registry's agents are written, moved and removed as the core does it.
    async fn replace(&self, path: AbsPath, text: String) -> Result<(), String> {
        service_files().replace(path, text).await
    }

    async fn rename(&self, from: AbsPath, to: AbsPath) -> Result<(), String> {
        service_files().rename(from, to).await
    }

    async fn remove_file(&self, path: AbsPath) -> Result<(), String> {
        service_files().remove_file(path).await
    }
}

fn service_files() -> mixdog_acp::files::ServiceFiles {
    mixdog_acp::files::ServiceFiles { files: Arc::new(mixdog_workspace::localfs::LocalFileService::new()), lane: mixdog_rt::testing::tokens().interactive_io }
}

/// The ACP registry as a test serves it: the index it was given, and a download that unpacks the fake agent as the build.
#[derive(Default)]
struct Registry {
    /// The index it serves; `None` is a registry that cannot be reached.
    index: Mutex<Option<Value>>,
    /// How many times its index was read.
    index_reads: AtomicUsize,
    /// The SHA-256 of the archive it serves; `None` serves one with the digest the build names.
    serves: Mutex<Option<String>>,
    /// The archives it was asked for, in order.
    downloads: Mutex<Vec<String>>,
    /// A download that never ends.
    hangs: AtomicBool,
    /// An unpack of a download that never ends goes on writing into its folder after the download was ended, as an
    /// extraction on its lane does, until `finish` is notified.
    lingers: AtomicBool,
    /// Notified once `unpack` has recorded the download and armed any lingering writer.
    entered: Notify,
    finish: Arc<Notify>,
    /// Notified once the lingering writer has written its late file and released `Unpacking`.
    late_done: Arc<Notify>,
}

impl Registry {
    /// Offers `version` of Google's official server, which is the fake agent, for this system, its archive at `archive`.
    fn offer(&self, version: &str, archive: &str) {
        let fake = mixdog_testkit::bin_exe!("mixdog-acp-fake-agent");
        let cmd = std::path::Path::new(&fake).file_name().expect("the fake's name").to_string_lossy().into_owned();
        let build = json!({ "archive": archive, "cmd": format!("./{cmd}"), "args": ["--uid="], "sha256": "ab".repeat(32) });
        let mut builds = serde_json::Map::new();
        builds.insert(mixdog_acp::registry::this_target().expect("a system the registry names").to_owned(), build);
        *self.index.lock().unwrap() =
            Some(json!({ "agents": [{ "id": "antigravity-acp", "version": version, "distribution": { "binary": Value::Object(builds) } }] }));
    }

    fn downloads(&self) -> Vec<String> {
        self.downloads.lock().unwrap().clone()
    }
}

#[async_trait]
impl mixdog_acp::registry::RegistryFetcher for Registry {
    async fn index(&self, _url: &str) -> Result<Value, String> {
        self.index_reads.fetch_add(1, Ordering::SeqCst);
        self.index.lock().unwrap().clone().ok_or_else(|| "the registry cannot be reached".to_owned())
    }

    #[allow(clippy::disallowed_methods, reason = "a test unpacks the fake agent as a build")]
    async fn unpack(
        &self,
        build: &mixdog_acp::registry::Build,
        _archive: &std::path::Path,
        into: &std::path::Path,
        held: mixdog_acp::registry::Unpacking,
    ) -> Result<(), String> {
        self.downloads.lock().unwrap().push(build.archive.clone());
        let served = self.serves.lock().unwrap().clone();
        if let Some(digest) = served {
            mixdog_acp::registry::check_digest(build, &digest)?;
        }
        if self.hangs.load(Ordering::SeqCst) {
            std::fs::create_dir_all(into).map_err(|error| error.to_string())?;
            if self.lingers.load(Ordering::SeqCst) {
                let (finish, late, late_done) = (self.finish.clone(), into.join("late"), self.late_done.clone());
                drop(tokio::spawn(async move {
                    finish.notified().await;
                    std::fs::create_dir_all(&late).and_then(|()| std::fs::write(late.join("part"), "written late")).expect("the late write");
                    drop(held);
                    late_done.notify_one();
                }));
            }
            self.entered.notify_one();
            std::future::pending::<()>().await;
        }
        self.entered.notify_one();
        std::fs::create_dir_all(into).map_err(|error| error.to_string())?;
        std::fs::copy(mixdog_testkit::bin_exe!("mixdog-acp-fake-agent"), into.join(&build.cmd)).map_err(|error| error.to_string())?;
        for helper in &build.helpers {
            std::fs::write(into.join(helper), "").map_err(|error| error.to_string())?;
        }
        Ok(())
    }
}

/// The address of the official server's archive on the host its builds come from.
const ARCHIVE: &str = "https://dl.google.com/agy-extensions/releases/agy-acp-server.zip";

/// The home Mixdog keeps for the preset `id` under the world's folder `dir`.
fn home_of(dir: &std::path::Path, id: &str) -> std::path::PathBuf {
    dir.join("acp-agents").join("homes").join(id)
}

/// The official server's home signed in, as its sign-in leaves it.
#[allow(clippy::disallowed_methods, reason = "a test signs the official server's home in")]
fn sign_in_home(dir: &std::path::Path, id: &str) {
    let folder = home_of(dir, id).join("antigravity-acp");
    std::fs::create_dir_all(&folder).expect("the home");
    std::fs::write(folder.join("settings.json"), r#"{"auth":{"type":"oauth-personal"}}"#).expect("the settings");
    std::fs::write(folder.join("acp_token.json"), "token").expect("the credential");
}

/// The world's `probe-cache.json`.
fn probe_cache(dir: &std::path::Path) -> std::path::PathBuf {
    dir.join("acp-agents").join("probe-cache.json")
}

/// What the official server preset `id`, run with `settings`, tells of itself, kept as a server that ran before told it.
#[allow(clippy::disallowed_methods, reason = "a test keeps what the server told of itself")]
fn keep_answers(dir: &std::path::Path, id: &str, settings: &[(&str, &str)]) {
    let setting = |name: &str| settings.iter().find(|(key, _)| *key == name).map(|(_, value)| *value);
    let listed: Value = setting("FAKE_AGENT_MODELS")
        .map_or_else(|| json!([{ "modelId": "gemini-a", "name": "Gemini A" }]), |models| serde_json::from_str(models).expect("JSON"));
    let available: Vec<Value> = listed.as_array().into_iter().flatten().map(|model| json!({ "id": model["modelId"], "name": model["name"] })).collect();
    let mut kept = serde_json::Map::new();
    kept.insert(
        id.to_owned(),
        json!({
            "version": setting("FAKE_AGENT_VERSION").unwrap_or("1.5.2"),
            "models": { "available": available, "current": "m1", "configOption": null },
            "plan": setting("FAKE_AGENT_PLAN"),
            "signOut": setting("FAKE_AGENT_NO_LOGOUT").is_none(),
        }),
    );
    std::fs::write(probe_cache(dir), Value::Object(kept).to_string()).expect("the kept answers");
}

struct World {
    agents: Arc<Agents>,
    processes: Arc<dyn ProcessManager>,
    /// The agent the world's sessions run on: the first of `presets`.
    preset: AgentPreset,
    presets: Vec<AgentPreset>,
    enabled: Arc<AtomicBool>,
    /// The threads a wake asked a turn for.
    woken: Arc<(Mutex<Vec<ThreadId>>, Notify)>,
    /// The places the agent's file reads opened.
    opened: Arc<Mutex<Vec<std::path::PathBuf>>>,
    /// What the agents keep across a restart of the app.
    refusals: Arc<Kept>,
    /// The ACP registry, which cannot be reached until it is given an index.
    registry: Arc<Registry>,
    /// Notified whenever the agents report a state change.
    changed: Arc<Notify>,
    /// What the fake agent tells as it happens.
    events: Events,
    dir: tempfile::TempDir,
}

/// What the fake agent tells as it happens (`FAKE_AGENT_EVENTS`), each on a connection of its own: what it holds back
/// goes on once the test lets go of what it told. The test waits on these, never on a file or a clock.
struct Events {
    address: String,
    told: Arc<(Mutex<Vec<Told>>, Notify)>,
}

/// A line the fake agent told, with the connection it waits on where it holds something back: dropping it lets it go on.
struct Told {
    line: String,
    _held: tokio::net::TcpStream,
}

impl Events {
    fn listen() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a local port");
        listener.set_nonblocking(true).expect("a listener that does not block");
        let address = listener.local_addr().expect("its address").to_string();
        let listener = tokio::net::TcpListener::from_std(listener).expect("the listener");
        let told: Arc<(Mutex<Vec<Told>>, Notify)> = Arc::default();
        let into = Arc::downgrade(&told);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let into = into.clone();
                tokio::spawn(async move {
                    let mut reader = tokio::io::BufReader::new(stream);
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.is_ok_and(|read| read > 0)
                        && let Some(told) = into.upgrade()
                    {
                        told.0.lock().unwrap().push(Told { line: line.trim_end().to_owned(), _held: reader.into_inner() });
                        told.1.notify_waiters();
                    }
                });
            }
        });
        Self { address, told }
    }

    /// Waits for the fake to tell a line `wanted` picks, and takes it.
    async fn next(&self, wanted: impl Fn(&str) -> bool) -> Told {
        within("what the fake agent tells", async {
            loop {
                let notified = self.told.1.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                {
                    let mut told = self.told.0.lock().unwrap();
                    if let Some(at) = told.iter().position(|told| wanted(&told.line)) {
                        return told.remove(at);
                    }
                }
                notified.await;
            }
        })
        .await
    }

    /// Waits for the fake to tell `line`.
    async fn told(&self, line: &str) -> Told {
        self.next(|told| told == line).await
    }

    /// Waits for the fake to tell a line that starts with `start`: the rest of it, and what was told.
    async fn after(&self, start: &str) -> (String, Told) {
        let told = self.next(|told| told.starts_with(start)).await;
        (told.line[start.len()..].to_owned(), told)
    }
}

/// The agents of an app that starts over `presets` in `dir`: what `refusals` keeps is all they share with the ones before.
#[allow(clippy::too_many_arguments, reason = "test harness helper wiring world collaborators")]
fn agents_of(
    presets: &[AgentPreset],
    processes: &Arc<dyn ProcessManager>,
    opened: &Arc<Mutex<Vec<std::path::PathBuf>>>,
    enabled: &Arc<AtomicBool>,
    refusals: &Arc<Kept>,
    registry: &Arc<Registry>,
    changed: &Arc<Notify>,
    dir: &std::path::Path,
) -> Arc<Agents> {
    agents_of_with_bridge(
        presets,
        processes,
        opened,
        enabled,
        refusals,
        registry,
        changed,
        dir,
        Some(Command { program: mixdog_testkit::bin_exe!("mixdog-acp-fake-agent"), args: vec!["mcp-bridge".into()] }),
    )
}

#[allow(clippy::too_many_arguments, reason = "test helper mirrors AgentsParts")]
fn agents_of_with_bridge(
    presets: &[AgentPreset],
    processes: &Arc<dyn ProcessManager>,
    opened: &Arc<Mutex<Vec<std::path::PathBuf>>>,
    enabled: &Arc<AtomicBool>,
    refusals: &Arc<Kept>,
    registry: &Arc<Registry>,
    changed: &Arc<Notify>,
    dir: &std::path::Path,
    mcp_bridge: Option<Command>,
) -> Arc<Agents> {
    let home = dir.join("home").to_string_lossy().into_owned();
    Agents::new(AgentsParts {
        refusals: refusals.clone(),
        presets: presets.to_vec(),
        processes: processes.clone(),
        files: Arc::new(Files(opened.clone())),
        fit: mixdog_acp::mcp::in_process_fit(),
        enabled: {
            let enabled = enabled.clone();
            Arc::new(move || enabled.load(Ordering::SeqCst))
        },
        changed: {
            let changed = changed.clone();
            Arc::new(move || changed.notify_waiters())
        },
        probe_cwd: dir.to_path_buf(),
        definitions: dir.join("acp-agents"),
        data_dir: dir.join("acp-agents"),
        temp_dir: dir.join("runtime-tmp"),
        env: Arc::new(move |name: &str| (name == "FAKE_HOME").then(|| home.clone())),
        mcp_bridge,
        registry: Some(registry.clone()),
    })
}

impl World {
    /// The feature on, over the fake agent with `settings`.
    fn new(settings: &[(&str, &str)]) -> Self {
        Self::build(settings, |_, _| {})
    }

    /// As [`World::new`], with the preset changed by `customize` (which is given the world's folder). The world's agent is
    /// the CLI's preset, on whose default model the suite's turns run.
    fn build(settings: &[(&str, &str)], customize: impl FnOnce(&mut AgentPreset, &std::path::Path)) -> Self {
        Self::of(&["antigravity-cli"], settings, |preset, dir| {
            // Which preset runs its agent's default model is pinned by `each_preset_offers_and_runs_only_its_own_models`.
            preset.quirks.runs_default = true;
            customize(preset, dir);
        })
    }

    /// The feature on, over the official server's fake with `settings`, installed where Mixdog keeps its build, signed in,
    /// and with what it told of itself when it last ran kept.
    fn official(settings: &[(&str, &str)]) -> Self {
        Self::of(&["antigravity"], settings, |_, _| {})
    }

    /// As [`World::official`], but with `ProcessScope::Shared` for tests covering shared-server hosting.
    fn official_shared(settings: &[(&str, &str)]) -> Self {
        Self::of(&["antigravity"], settings, |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared)
    }

    /// The feature on, over the shipped presets `ids` as they are, each on the fake: a CLI's command is the fake, and a
    /// registry agent's installed build (the version `FAKE_AGENT_VERSION` names), its home signed in and its answers kept
    /// as a server that ran before left them. The first, which `customize` changes, is the one the world's sessions run on.
    fn of(ids: &[&str], settings: &[(&str, &str)], customize: impl FnOnce(&mut AgentPreset, &std::path::Path)) -> Self {
        let dir = tempfile::tempdir().expect("temp dir");
        let file = |name: &str| dir.path().join(name).to_string_lossy().into_owned();
        let events = Events::listen();
        // Every run of the fake starts in the world's folder and reads its settings there.
        let mut lines: Vec<String> = settings.iter().map(|(name, value)| format!("{name}={value}")).collect();
        lines.extend([
            format!("FAKE_AGENT_LOG={}", file("agent.log")),
            format!("FAKE_AGENT_VERSION_FILE={}", file("version")),
            format!("FAKE_AGENT_SIGNED_IN_FILE={}", file("signed-in")),
            format!("FAKE_AGENT_SIGNED_OUT_FILE={}", file("signed-out")),
            format!("FAKE_AGENT_EVENTS={}", events.address),
        ]);
        #[allow(clippy::disallowed_methods, reason = "a test writes the fake agent's settings")]
        std::fs::write(dir.path().join("fake-agent.env"), lines.join("\n")).expect("the fake's settings");
        let fake = mixdog_testkit::bin_exe!("mixdog-acp-fake-agent");
        let shipped = mixdog_acp::preset::test_presets();
        let mut presets: Vec<AgentPreset> = ids
            .iter()
            .map(|id| {
                let mut preset = shipped.iter().find(|preset| preset.id == *id).expect("a shipped preset").clone();
                // A session handed tools starts the fake in a folder of its own, which has no settings file.
                preset.env.extend(lines.iter().filter_map(|line| line.split_once('=')).map(|(name, value)| (name.to_owned(), value.to_owned())));
                if let Distribution::Registry { helpers, source, .. } = &mut preset.distribution {
                    // The suite's registry agent follows the fake registry's index; the shipped preset's held version
                    // has tests of its own.
                    *source = BuildSource::Index { index_url: "https://registry.example/registry.json".into(), agent_id: "antigravity-acp".into() };
                    let helpers = helpers.clone();
                    preset.env.push(("FAKE_AGENT_OFFICIAL".into(), "1".into()));
                    let version = settings.iter().find(|(name, _)| *name == "FAKE_AGENT_VERSION").map_or("1.5.2", |(_, version)| *version);
                    let installed = json!({ "version": version, "cmd": fake, "args": ["acp", "--from-manifest"], "sha256": "" });
                    let folder = dir.path().join("acp-agents").join("bin").join(&preset.id);
                    let build = folder.join(version);
                    #[allow(clippy::disallowed_methods, reason = "a test installs the fake as Mixdog keeps a registry agent's build")]
                    {
                        std::fs::create_dir_all(&build)
                            .and_then(|()| std::fs::write(folder.join("installed.json"), installed.to_string()))
                            .expect("the install");
                        for helper in &helpers {
                            std::fs::write(build.join(helper), "").expect("the helper");
                        }
                    }
                    sign_in_home(dir.path(), &preset.id);
                    keep_answers(dir.path(), &preset.id, settings);
                } else {
                    preset.command = fake.clone();
                    preset.args = vec!["acp".into()];
                    // No test runs the vendor's installer.
                    preset.distribution = Distribution::Cli { installer: None, installed_at: Vec::new(), update_args: Some(vec!["update".into()]) };
                }
                preset
            })
            .collect();
        customize(&mut presets[0], dir.path());
        let preset = presets[0].clone();
        let processes: Arc<dyn ProcessManager> =
            Arc::new(mixdog_spawn::LocalProcessManager::new(mixdog_rt::testing::tokens().spawn_io, mixdog_spawn::ProcessConfig::default()));
        let enabled = Arc::new(AtomicBool::new(true));
        let opened: Arc<Mutex<Vec<std::path::PathBuf>>> = Arc::default();
        let woken: Arc<(Mutex<Vec<ThreadId>>, Notify)> = Arc::default();
        #[allow(clippy::disallowed_methods, reason = "a test writes the file its agent reads")]
        std::fs::write(dir.path().join("note.txt"), "hello\nsecond line\n").expect("the note");
        let refusals: Arc<Kept> = Arc::default();
        let registry: Arc<Registry> = Arc::default();
        let changed: Arc<Notify> = Arc::default();
        let agents = agents_of(&presets, &processes, &opened, &enabled, &refusals, &registry, &changed, dir.path());
        agents.bind_wake({
            let woken = woken.clone();
            Arc::new(move |thread: &ThreadId| {
                woken.0.lock().unwrap().push(thread.clone());
                woken.1.notify_waiters();
            })
        });
        Self { agents, processes, preset, presets, enabled, woken, opened, refusals, registry, changed, events, dir }
    }

    /// The app is started again: new agents, over what the ones before kept.
    fn restart(&mut self) {
        self.agents.release_all();
        self.agents = agents_of(&self.presets, &self.processes, &self.opened, &self.enabled, &self.refusals, &self.registry, &self.changed, self.dir.path());
    }

    /// Rebuilds the world's `Agents` without an `mcp_bridge`, so an agent that does not advertise
    /// HTTP MCP capability receives no tool server during ACP negotiation.
    fn without_mcp_bridge(&mut self) {
        self.agents.release_all();
        self.agents = agents_of_with_bridge(
            &self.presets,
            &self.processes,
            &self.opened,
            &self.enabled,
            &self.refusals,
            &self.registry,
            &self.changed,
            self.dir.path(),
            None,
        );
    }

    /// Waits for the fake agent to have logged `line`.
    async fn logs(&self, line: &str) {
        within(line, async {
            while self.logged(line) == 0 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
    }

    fn cwd(&self) -> AbsPath {
        AbsPath::new(self.dir.path()).expect("an absolute temp dir")
    }

    /// What the fake agent was asked, a line per start and per method.
    fn log(&self) -> Vec<String> {
        #[allow(clippy::disallowed_methods, reason = "a test reads the fake agent's own log")]
        let text = std::fs::read_to_string(self.dir.path().join("agent.log")).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    }

    /// The settings value's entry of the one agent once the feature's own check of it has ended.
    async fn checked(&self) -> Value {
        self.agents.recheck();
        within("the check", self.agents.look(&self.preset)).await;
        self.agents.status()["agents"][0].clone()
    }

    fn logged(&self, line: &str) -> usize {
        self.log().iter().filter(|logged| *logged == line).count()
    }

    /// Waits for every process the world started to have exited.
    async fn all_exited(&self) {
        within("every process to exit", async {
            while self.processes.list().iter().any(|process| process.exit.is_none()) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
    }

    fn context(&self, cancel: CancellationToken) -> TurnContext {
        TurnContext {
            turn: TurnId::from("turn-1"),
            model: "default".into(),
            effort: None,
            now_ms: Arc::new(|| 0_i64),
            cancel,
            progress: None,
            calls: None,
            on_tool_result: None,
            prompt_permit: None,
            steer_port: None,
            send_now: None,
            record: None,
            selected_window: mixdog_acp::runs::AcpWindow::Automatic,
            attachments: None,
            pictures: None,
            transcript: None,
            output_produced: None,
            mid_turn_compaction: None,
            compaction_guard: mixdog_agent::limits::CompactionGuard::default(),
            call_ids: mixdog_acp::turn::TurnCallIds::default(),
            defer_final: None,
            defer_cut_short_notice: false,
            tail_reminder: None,
            fit: mixdog_acp::mcp::in_process_fit(),
        }
    }

    /// One turn as a run serves it: `input` is the turn's input row, `stored` what the conversation's header holds.
    async fn serve(&self, surface: &Surface, input: Value, stored: Option<&str>, model: &str, cancel: CancellationToken) -> TurnEnd {
        // A test holds several turns at once; each is a turn's whole state, kept off the test thread's stack.
        Box::pin(self.serve_with(surface, input, stored.map(held), Some("RULES"), model, cancel, Turns::default())).await
    }

    /// [`World::serve`] with the session's prompt `rules` and what `turns` gives the turn.
    #[allow(clippy::too_many_arguments, reason = "a test's one entry to a served turn")]
    async fn serve_with(
        &self,
        surface: &Surface,
        input: Value,
        stored: Option<Stored>,
        rules: Option<&str>,
        model: &str,
        cancel: CancellationToken,
        turns: Turns,
    ) -> TurnEnd {
        let turns = Arc::new(turns);
        let homes: Vec<AbsPath> = [self.dir.path().join("home"), home_of(self.dir.path(), &self.preset.id)].into_iter().filter_map(AbsPath::new).collect();
        let pictures = mixdog_acp::turn::Pictures { keep: turns.clone(), files: Arc::new(Files(self.opened.clone())), homes };
        let request = TurnRequest {
            thread: thread(),
            cwd: turns.cwd.clone().unwrap_or_else(|| self.cwd()),
            stored,
            rules: rules.map(str::to_owned),
            input,
            conversation: turns.clone(),
            attachments: turns.clone(),
            last_context_tokens: turns.last_context_tokens,
            context_window: turns.context_window,
        };
        let context = TurnContext {
            model: model.to_owned(),
            progress: turns.progress.clone(),
            calls: turns.calls.clone(),
            selected_window: turns.selected_window.map(mixdog_acp::runs::AcpWindow::Tokens).unwrap_or_default(),
            pictures: Some(pictures),
            ..self.context(cancel)
        };
        mixdog_acp::runs::serve(&self.agents, &self.preset, request, Arc::new(surface.clone()), context).await
    }

    /// The user's message `whoami` served on `preset` with the route's `model`, in a conversation that holds no agent session.
    async fn serve_on(&self, preset: &AgentPreset, model: &str) -> TurnEnd {
        let turns = Arc::new(Turns::default());
        let request = TurnRequest {
            thread: thread(),
            cwd: self.cwd(),
            stored: None,
            rules: Some("RULES".into()),
            input: json!({ "role": "user", "content": "whoami" }),
            conversation: turns.clone(),
            attachments: turns,
            last_context_tokens: None,
            context_window: None,
        };
        let context = TurnContext { model: model.to_owned(), ..self.context(CancellationToken::new()) };
        mixdog_acp::runs::serve(&self.agents, preset, request, Arc::new(Surface::default()), context).await
    }

    /// A user's message `text` served as a turn of a conversation that holds no agent session.
    async fn ask(&self, surface: &Surface, text: &str, turns: Turns) -> TurnEnd {
        within(
            "the turn",
            self.serve_with(surface, json!({ "role": "user", "content": text }), None, Some("RULES"), "default", CancellationToken::new(), turns),
        )
        .await
    }

    /// Waits for the agent's own reply to have asked for `count` turns.
    async fn wakes(&self, count: usize) {
        within("the wake", async {
            loop {
                let asked = self.woken.1.notified();
                tokio::pin!(asked);
                asked.as_mut().enable();
                if self.woken.0.lock().unwrap().len() >= count {
                    return;
                }
                asked.await;
            }
        })
        .await;
    }

    /// A turn of the `hang` prompt, stopped once its first row is committed.
    async fn hang_until_stopped(&self, surface: &Surface) -> TurnEnd {
        let cancel = CancellationToken::new();
        let thread = thread();
        let running = self.prompt(&thread, surface, "hang", None, cancel.clone());
        let stop = async {
            surface.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
            cancel.cancel();
        };
        within("the stop", async { tokio::join!(running, stop) }).await.0
    }

    /// One prompt turn of `thread`, reported to `surface`.
    async fn prompt(&self, thread: &ThreadId, surface: &Surface, text: &str, stored: Option<&str>, cancel: CancellationToken) -> TurnEnd {
        self.prompt_with(thread, surface, text, stored, cancel, None).await
    }

    /// [`World::prompt`] in a turn that runs the session's tools with `calls`.
    async fn prompt_with(
        &self,
        thread: &ThreadId,
        surface: &Surface,
        text: &str,
        stored: Option<&str>,
        cancel: CancellationToken,
        calls: Option<Arc<HandedCalls>>,
    ) -> TurnEnd {
        let session = self.agents.session(thread, &self.preset, self.cwd(), stored.map(held), Some("RULES".into())).await.expect("the agent starts");
        let context = TurnContext { calls, ..self.context(cancel) };
        mixdog_acp::turn::run(&session, Arc::new(surface.clone()), Ask::Prompt(vec![json!({ "type": "text", "text": text })]), context).await
    }

    /// The processes the world started that run now.
    fn live(&self) -> Vec<mixdog_protocol::ProcessHandle> {
        self.processes.list().into_iter().filter(|process| process.exit.is_none()).map(|process| process.handle).collect()
    }

    /// Waits for the process `handle` to exit, as its events tell it, and tells how it ended.
    async fn exited(&self, handle: &mixdog_protocol::ProcessHandle) -> mixdog_core_api::domain::process::ProcessExit {
        let mut events = self.processes.subscribe(handle, None).expect("the process's events");
        within("the process's exit", async {
            while let Some(event) = mixdog_core_api::domain::common::EventSource::next(events.as_mut()).await {
                if let mixdog_core_api::domain::process::ProcessEvent::Exited { exit, .. } = event {
                    return exit;
                }
            }
            self.exit_of(handle).expect("an exit once its events end")
        })
        .await
    }

    /// What a call that opens a session on the shared server beside the thread's (`opener`) is answered.
    async fn opened_beside(&self, opener: Opener) -> String {
        match opener {
            Opener::Chat => Box::pin(self.answer_in(&ThreadId::from("sess_b"), &self.folder("b"), "whoami")).await,
            Opener::Search => {
                let request = mixdog_tools::web::AcpSearchRequest {
                    provider: "acp-antigravity".into(),
                    model: "default".into(),
                    effort: None,
                    query: "whoami".into(),
                    site: None,
                    locale: None,
                    max_results: 5,
                    context_size: "low".into(),
                };
                let search = mixdog_acp::search::AgentWebSearch::new(self.agents.clone());
                let reply = within("the search", mixdog_tools::web::AcpSearchBackend::search(search.as_ref(), request, &CancellationToken::new())).await;
                reply.expect("the search's answer").answer
            }
            Opener::Image => {
                let request = mixdog_acp::image::AcpImageRequest {
                    provider: "acp-antigravity".into(),
                    prompt: "a sunset over mountains".into(),
                    aspect_ratio: Some("16:9".into()),
                    references: Vec::new(),
                };
                let image = mixdog_acp::image::AgentImageGen::new(self.agents.clone());
                let generated = within("the image", Box::pin(image.generate(request, &CancellationToken::new()))).await.expect("the image");
                generated.revised_prompt.unwrap_or_default()
            }
        }
    }

    /// The folder `name` of the world's folder, made: the folder of a session of its own.
    fn folder(&self, name: &str) -> AbsPath {
        let path = self.dir.path().join(name);
        #[allow(clippy::disallowed_methods, reason = "a test makes a session's folder")]
        std::fs::create_dir_all(&path).expect("the folder");
        AbsPath::new(path).expect("an absolute folder")
    }

    /// One prompt turn of `thread` in `cwd`, its conversation holding the agent's session `stored`, reported to `surface`.
    async fn prompt_in(&self, thread: &ThreadId, cwd: &AbsPath, surface: &Surface, text: &str, stored: Option<&str>, cancel: CancellationToken) -> TurnEnd {
        let session = self.agents.session(thread, &self.preset, cwd.clone(), stored.map(held), Some("RULES".into())).await.expect("the agent starts");
        mixdog_acp::turn::run(&session, Arc::new(surface.clone()), Ask::Prompt(vec![json!({ "type": "text", "text": text })]), self.context(cancel)).await
    }

    /// What the agent answers `text` in `thread`'s session in `cwd`.
    async fn answer_in(&self, thread: &ThreadId, cwd: &AbsPath, text: &str) -> String {
        let end = within("the turn", self.prompt_in(thread, cwd, &Surface::default(), text, None, CancellationToken::new())).await;
        completed_text(&end).to_owned()
    }

    /// The temporary folders the starts of the official server were given, in order: Mixdog's own, not a check's.
    fn server_temps(&self) -> Vec<std::path::PathBuf> {
        let root = self.dir.path().join("runtime-tmp");
        self.log().iter().filter_map(|line| line.strip_prefix("official temp=")).map(std::path::PathBuf::from).filter(|temp| temp.starts_with(&root)).collect()
    }

    /// How the process `handle` ended; `None` while it runs.
    fn exit_of(&self, handle: &mixdog_protocol::ProcessHandle) -> Option<mixdog_core_api::domain::process::ProcessExit> {
        self.processes.list().into_iter().find(|process| &process.handle == handle).and_then(|process| process.exit)
    }
}

/// The exit of a process that ended as the end of its input ended it.
const CLOSED: mixdog_core_api::domain::process::ProcessExit =
    mixdog_core_api::domain::process::ProcessExit { status: mixdog_core_api::domain::process::ExitStatus::Code(0), killed: None };

#[allow(clippy::disallowed_methods, reason = "a test looks at the folders the agents keep")]
fn exists(path: &std::path::Path) -> bool {
    path.exists()
}

/// The URL and the bearer token of the session's tool server, from the fake's `servers` answer.
fn tool_server(said: &str) -> (String, String) {
    let servers: Value = serde_json::from_str(said.strip_prefix("servers=").unwrap_or_else(|| panic!("not the session's servers: {said}"))).expect("JSON");
    let token = servers[0]["headers"][0]["value"].as_str().expect("the token").to_owned();
    (servers[0]["url"].as_str().expect("the URL").to_owned(), token)
}

/// The agent's session `id` as a conversation holds it after a turn with `"RULES"`.
fn held(id: &str) -> Stored {
    Stored { session_id: id.to_owned(), prompt: Some(mixdog_acp::session::digest("RULES")) }
}

/// How long a test waits for what it awaits, in real time.
const BUDGET: Duration = Duration::from_secs(60);

/// `wait`, failing the test once [`BUDGET`] of real time passed: a clock the test moves (`tokio::time::pause`) is not the
/// budget's.
async fn within<T>(what: &str, wait: impl Future<Output = T>) -> T {
    let (spent, budget) = tokio::sync::oneshot::channel::<()>();
    #[allow(clippy::disallowed_methods, reason = "the budget is real time, which no paused test clock moves")]
    std::thread::spawn(move || {
        std::thread::sleep(BUDGET);
        let _ = spent.send(());
    });
    tokio::select! {
        biased;
        value = wait => value,
        Ok(()) = budget => panic!("{what} did not happen"),
    }
}

fn thread() -> ThreadId {
    ThreadId::from("sess_acp")
}

fn completed_text(end: &TurnEnd) -> &str {
    match end {
        TurnEnd::Completed { text, .. } => text,
        other => panic!("the turn did not complete: {other:?}"),
    }
}

fn decided(decision: Value) -> ApprovalResolution {
    serde_json::from_value(json!({ "kind": "decided", "decision": decision, "device": "PC", "connectionKind": "desktop", "at": 0 })).expect("a resolution")
}

#[tokio::test]
async fn a_prompts_stream_becomes_live_items_and_committed_rows() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = within("the turn", world.prompt(&thread(), &surface, "stream", None, CancellationToken::new())).await;
    assert_eq!(end, TurnEnd::Completed { text: "Done.".into(), stop_reason: Some("end_turn".into()), tool_calls: 2 });

    let events = surface.events();
    assert!(matches!(events.iter().find(|event| !matches!(event, Event::Mark(_))), Some(Event::Started(ThreadItem::Reasoning { .. }))), "{events:?}");
    assert!(events.iter().any(|event| matches!(event, Event::ReasoningDelta(text) if text == "thinking")), "{events:?}");
    assert!(events.iter().any(|event| matches!(event, Event::ReasoningDone(text) if text == "thinking")), "{events:?}");
    assert_eq!(surface.streamed(), "Hello worldDone.");
    assert_eq!(events.iter().filter(|event| matches!(event, Event::Started(ThreadItem::AgentMessage { .. }))).count(), 2);

    let rows = surface.rows();
    let roles: Vec<&str> = rows.iter().map(|row| row["role"].as_str().unwrap_or_default()).collect();
    assert_eq!(roles, ["assistant", "tool", "assistant", "tool", "assistant", "tool", "assistant"], "{rows:?}");
    // The text shown before a call is the call's assistant row, under the item it streamed as.
    assert_eq!(rows[0]["content"], "Hello world");
    // A call's id carries its turn, and its name is one every provider takes as a tool's name.
    assert_eq!(rows[0]["toolCalls"][0]["id"], "turn-1.t1");
    assert_eq!(rows[0]["toolCalls"][0]["name"], "shell");
    assert_eq!(rows[0]["toolCalls"][0]["arguments"], json!({ "command": "npm test" }));
    assert_eq!((&rows[1]["toolCallId"], &rows[1]["content"]), (&json!("turn-1.t1"), &json!("ok")));
    assert_eq!(rows[2]["toolCalls"][0]["name"], "antigravity_edit");
    let diff = rows[3]["uiDiff"].as_str().expect("the edit's diff");
    assert!(diff.contains("a.txt") && diff.contains("-one") && diff.contains("+two"), "{diff}");
    assert_eq!(rows[4]["toolCalls"][0]["name"], "todo");
    assert_eq!(
        rows[4]["toolCalls"][0]["arguments"]["items"],
        json!([{ "content": "first", "status": "completed" }, { "content": "second", "status": "in_progress" }])
    );
    assert_eq!(rows[5]["content"], "[x] first\n[>] second");
    assert_eq!(rows[6]["content"], "Done.");
    let streamed_item = events.iter().find_map(|event| match event {
        Event::Started(ThreadItem::AgentMessage { id, .. }) => Some(id.clone()),
        _ => None,
    });
    let committed_item = events.iter().find_map(|event| match event {
        Event::Commit(item) => Some(item.iid.clone()),
        _ => None,
    });
    assert_eq!(streamed_item, committed_item);

    let usage = events.iter().find_map(|event| match event {
        Event::Usage(usage) => Some(usage.clone()),
        _ => None,
    });
    let usage = usage.expect("the prompt's usage");
    assert_eq!((usage.input_tokens, usage.output_tokens, usage.cached_read_tokens, usage.tool_calls), (10, 5, 2, 2));
}

#[tokio::test]
async fn a_permission_request_is_asked_on_the_session_and_its_answer_returns_to_the_agent() {
    let world = World::new(&[]);
    let once = decided(json!({ "approved": true }));
    let rejected = decided(json!({ "approved": false }));
    let interrupted = ApprovalResolution::Interrupted { at: 0 };
    let for_session = decided(json!({ "approved": true, "remember": "session" }));
    // Whatever the user wants remembered, the agent is answered for this one call.
    // A session with nobody to ask (`None`) refuses.
    for (answer, said) in
        [(Some(once), "option:once"), (Some(rejected), "option:no"), (Some(interrupted), "cancelled"), (None, "option:no"), (Some(for_session), "option:once")]
    {
        let surface = Surface::default();
        surface.0.answers.lock().unwrap().extend(answer);
        let end = within("the turn", world.prompt(&thread(), &surface, "permission", None, CancellationToken::new())).await;
        assert_eq!(completed_text(&end), said);
        let asks = surface.0.asks.lock().unwrap().clone();
        assert_eq!(asks.len(), 1);
        assert_eq!(asks[0].tool.as_deref(), Some("antigravity_execute"));
        assert_eq!(asks[0].reason.as_deref(), Some("Delete build"));
        assert_eq!(asks[0].payload["args"]["command"], "rm -rf build");
        // The card's words are the client's: the agent and whether its call has a title are data.
        assert_eq!(asks[0].payload["agent"], json!({ "id": "antigravity-cli", "label": "Antigravity" }));
        assert_eq!(asks[0].payload["untitled"], false);
        // The call has its card before the user is asked, under the id the ask names.
        let call = surface.rows()[0]["toolCalls"][0]["id"].as_str().expect("the call's id").to_owned();
        assert!(call.starts_with("turn-1.p1"), "{call}");
        assert_eq!(asks[0].call_id.as_ref().map(|id| id.as_str()), Some(call.as_str()));
        // The wait on the user reads as the loop's approval wait does: the spinner got its mark, once, before the ask.
        assert_eq!(surface.events().iter().filter(|event| matches!(event, Event::Mark(CallMark::ToolApproval))).count(), 1);
    }
    // What the user approved for the session is Mixdog's to remember, under the policy's key of the action: the tool
    // the agent named. That tool's next call is not asked about.
    let surface = Surface::default();
    let end = within("the turn", world.prompt(&thread(), &surface, "permission", None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "option:once");
    assert!(surface.0.asks.lock().unwrap().is_empty());
    // Another tool of the same kind is: the approval covered `run_command`, not every command the agent runs.
    let surface = Surface::default();
    within("the turn", world.prompt(&thread(), &surface, "permission run_script", None, CancellationToken::new())).await;
    let asks = surface.0.asks.lock().unwrap().clone();
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0].remember, [mixdog_protocol::ApprovalRemember::Session, mixdog_protocol::ApprovalRemember::Always]);
    // A deletion is never remembered, as the policy never remembers one: the session's approval is not offered for it,
    // and an approval of it answers that one call.
    for _ in 0..2 {
        let surface = Surface::default();
        surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true, "remember": "session" })));
        within("the turn", world.prompt(&thread(), &surface, "permission delete_file", None, CancellationToken::new())).await;
        let asks = surface.0.asks.lock().unwrap().clone();
        assert_eq!(asks.len(), 1);
        assert_eq!(asks[0].remember, [mixdog_protocol::ApprovalRemember::Always]);
    }
    // The session's end forgets it.
    world.agents.release(&thread());
    let surface = Surface::default();
    within("the turn", world.prompt(&thread(), &surface, "permission", None, CancellationToken::new())).await;
    assert_eq!(surface.0.asks.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn a_cancel_stops_the_turn_and_closes_what_it_left_open() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = world.hang_until_stopped(&surface).await;
    assert_eq!(end, TurnEnd::Interrupted);
    let rows = surface.rows();
    assert_eq!(rows[0]["content"], "working");
    assert_eq!(rows[0]["toolCalls"][0]["id"], "turn-1.h1");
    assert_eq!((&rows[1]["role"], &rows[1]["toolCallId"], &rows[1]["content"]), (&json!("tool"), &json!("turn-1.h1"), &json!("Cancelled")));
    let process = world.agents.running(&thread()).expect("the session's agent").connection.handle().clone();
    // The next prompt is taken by the same process as a new turn, once the agent has closed the cancelled one: the
    // agent read the cancel before it, in the order they were written.
    let next = Surface::default();
    let end = within("the next turn", world.prompt(&thread(), &next, "whoami", None, CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1 resumed=false"), "{end:?}");
    assert_eq!(world.agents.running(&thread()).expect("the session's agent").connection.handle(), &process);
    // Two processes ran in ACP mode: the one the check of the CLI opened a session in, and the session's own. No third
    // was started for the next turn, and the agent was told to cancel once.
    assert_eq!((world.logged("start acp"), world.logged("session/cancel")), (2, 1));
    // What the agent still sent for the cancelled prompt is in neither turn.
    assert_eq!(next.rows().len(), 1, "{:?}", next.rows());
}

/// The prompt is the turn's request, as a provider's is: once the agent holds a prompt it answers nothing to, the
/// watchdog judges the turn by the first-answer deadline counted from the prompt's send, and its stop ends the turn.
#[tokio::test]
async fn a_prompt_the_agent_answers_nothing_to_is_stopped_by_the_watchdog() {
    use mixdog_agent::agent_tool::progress::stale_report;
    use mixdog_agent::agent_tool::watchdog::{AgentKind, Overrides, is_watchdog_abort, resolve_policy};
    let world = World::new(&[]);
    let surface = Surface::default();
    let cancel = CancellationToken::new();
    let clock = Arc::new(std::sync::atomic::AtomicI64::new(1_000));
    let (progress, mut watched) = tokio::sync::watch::channel(mixdog_core_run::run_host::progress::RunProgress::default());
    let session = world.agents.session(&thread(), &world.preset, world.cwd(), None, Some("RULES".into())).await.expect("the agent starts");
    let read_clock = clock.clone();
    let context = TurnContext { now_ms: Arc::new(move || read_clock.load(Ordering::SeqCst)), progress: Some(progress), ..world.context(cancel.clone()) };
    let running = mixdog_acp::turn::run(&session, Arc::new(surface.clone()), Ask::Prompt(vec![json!({ "type": "text", "text": "mute" })]), context);
    let policy =
        resolve_policy(AgentKind { name: None, hidden: false, stall_cap_idle_seconds: None }, Overrides::default(), &|_: &str| -> Option<String> { None });
    let watchdog = async {
        let sent = clock.load(Ordering::SeqCst);
        // The agent holds the prompt: the turn waits on its first answer.
        watched
            .wait_for(|progress| progress.snapshot(sent).is_some_and(|snapshot| snapshot.waiting_for_first_semantic && !snapshot.waiting_for_transport))
            .await
            .expect("the turn's progress");
        let verdict = |at: i64| stale_report(&watched.borrow().snapshot(at).expect("a snapshot"), at, &policy);
        assert_eq!(verdict(sent + policy.first_semantic_ms), None, "no verdict before the deadline has passed");
        let stalled = verdict(sent + policy.first_semantic_ms + 1).expect("the watchdog's verdict");
        assert!(is_watchdog_abort(&stalled), "{stalled}");
        // The watchdog's stop.
        cancel.cancel();
    };
    let (end, ()) = within("the watchdog's stop", async { tokio::join!(running, watchdog) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    world.logs("session/cancel").await;
}

#[tokio::test]
async fn the_agents_process_is_gone_once_its_session_is_released() {
    let dir_of_pid = tempfile::tempdir().expect("temp dir");
    let pid_file = dir_of_pid.path().join("child.pid");
    let world = World::new(&[("FAKE_AGENT_CHILD_PID_FILE", &pid_file.to_string_lossy())]);
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert!(matches!(end, TurnEnd::Completed { .. }));
    let session = world.agents.running(&thread()).expect("the session's agent");
    let handle = session.connection.handle().clone();
    assert!(world.processes.list().iter().any(|process| process.handle == handle && process.exit.is_none()));
    // The agent has a child of its own, which is part of what the session owns.
    #[allow(clippy::disallowed_methods, reason = "a test reads the fake agent's own file")]
    let child_pid: u32 = std::fs::read_to_string(&pid_file).expect("the child's pid").trim().parse().expect("a pid");
    let child = TrackedProc { pid: child_pid, lock: std::path::PathBuf::from(format!("{}.lock", pid_file.display())) };
    assert!(process_alive(&child), "the agent's child runs while its session does");

    world.agents.release(&thread());
    within("the agent's exit", session.connection.exited().cancelled()).await;
    assert!(world.agents.running(&thread()).is_none());
    assert!(world.processes.list().iter().all(|process| process.handle != handle || process.exit.is_some()));
    within("the child's end", async {
        while process_alive(&child) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
}

/// Process tracked by its exclusive OS file lock so PID reuse under parallel test runs cannot make a reaped process look live.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct TrackedProc {
    pid: u32,
    lock: std::path::PathBuf,
}

#[allow(clippy::disallowed_methods, reason = "test probes fake server process lock file")]
fn lock_held(lock: &std::path::Path) -> bool {
    let file = std::fs::OpenOptions::new().read(true).write(true).open(lock).unwrap_or_else(|error| panic!("open lock {}: {error}", lock.display()));
    match file.try_lock() {
        Ok(()) => false,
        Err(std::fs::TryLockError::WouldBlock) => true,
        Err(std::fs::TryLockError::Error(error)) => panic!("probe lock {}: {error}", lock.display()),
    }
}

/// Whether the tracked process still holds its exclusive OS file lock.
fn process_alive(target: &TrackedProc) -> bool {
    lock_held(&target.lock)
}

#[tokio::test]
async fn a_stored_session_is_resumed_in_a_new_process_and_never_loaded() {
    let world = World::new(&[]);
    let first = within("the first turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    // A new session carries Mixdog's rules where the agent advertises a place for them, and is offered file reads only:
    // neither file writes nor a terminal, so the agent edits with its own diff edits and runs its own commands.
    assert_eq!(completed_text(&first), "session=sess-1 resumed=false loaded=false append=RULES model=m1 read=true write=false terminal=false lead= images=0");
    let stored = world.agents.running(&thread()).expect("the session's agent").session_id.clone();

    // The daemon restarted: the agent's process is gone and the session holds only the agent's session id. The reopen
    // carries Mixdog's prompt as the open did.
    world.agents.release(&thread());
    let second = within("the second turn", world.prompt(&thread(), &Surface::default(), "whoami", Some(&stored), CancellationToken::new())).await;
    assert!(completed_text(&second).starts_with("session=sess-1 resumed=true loaded=false append=RULES model="), "{second:?}");
    let log = world.log();
    assert!(log.iter().any(|line| line == "session/resume"), "{log:?}");
    assert!(!log.iter().any(|line| line == "session/load"), "{log:?}");
}

#[tokio::test]
async fn a_cli_older_than_the_presets_minimum_is_reported_and_never_started_as_an_agent() {
    let world = World::new(&[("FAKE_AGENT_VERSION", "1.3.3")]);
    let refused = within("the refusal", world.agents.session(&thread(), &world.preset, world.cwd(), None, None)).await.err();
    assert_eq!(refused, Some(Refusal::NotReady(Readiness::VersionTooOld { version: "1.3.3".into() })));
    assert_eq!(world.log(), ["version"]);
    let status = world.agents.status();
    assert_eq!(status["agents"][0]["state"], "versionTooOld");
    assert_eq!(status["agents"][0]["version"], "1.3.3");
    assert_eq!(status["agents"][0]["minimumVersion"], "1.5.1");
    assert!(world.agents.picker_rows().is_empty());
    assert!(world.processes.list().iter().all(|process| process.exit.is_some()));
}

#[tokio::test]
async fn a_signed_out_cli_and_a_ready_one_are_told_apart() {
    let signed_out = World::new(&[("FAKE_AGENT_SIGNED_OUT", "1")]);
    let agent = signed_out.checked().await;
    assert_eq!(agent["state"], "signedOut");
    assert_eq!(agent["message"], "Authentication required");
    assert_eq!(agent["canSignIn"], true);
    assert!(signed_out.agents.picker_rows().is_empty());

    let ready = World::new(&[]);
    let agent = ready.checked().await;
    assert_eq!(agent["state"], "ready");
    assert_eq!(agent["models"], json!([{ "id": "m1", "name": "Model One" }, { "id": "m2", "name": "Model Two" }]));
    // The check's own session is closed in the agent, and its process is gone.
    assert_eq!(ready.logged("session/close"), 1);
    ready.all_exited().await;
    let rows = ready.agents.picker_rows();
    let listed: Vec<(&str, &str)> = rows.iter().map(|row| (row["id"].as_str().unwrap(), row["display"].as_str().unwrap())).collect();
    assert_eq!(listed, [("m1", "Antigravity · Model One"), ("m2", "Antigravity · Model Two")]);
    assert!(rows.iter().all(|row| row["provider"] == "acp-antigravity-cli" && row["runner"] == "acp"));
}

#[tokio::test]
async fn with_the_feature_off_nothing_is_reachable_and_no_process_is_started() {
    let world = World::new(&[]);
    world.enabled.store(false, Ordering::SeqCst);
    let refused = world.agents.session(&thread(), &world.preset, world.cwd(), None, None).await.err();
    assert_eq!(refused, Some(Refusal::Off));
    world.agents.recheck();
    assert!(world.agents.install().await.is_err());
    let status = world.agents.status();
    assert_eq!(status["enabled"], false);
    assert_eq!(status["agents"][0]["state"], "off");
    assert!(world.agents.picker_rows().is_empty());
    assert!(world.agents.selectable(&world.preset).is_err());
    assert!(world.log().is_empty());
    assert!(world.processes.list().is_empty());

    // Turning the feature off ends the agents it started.
    world.enabled.store(true, Ordering::SeqCst);
    within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    let session = world.agents.running(&thread()).expect("the session's agent");
    world.enabled.store(false, Ordering::SeqCst);
    world.agents.status();
    within("the agent's exit", session.connection.exited().cancelled()).await;
    assert!(world.agents.running(&thread()).is_none());
}

#[tokio::test]
async fn a_reply_the_agent_begins_after_its_turn_asks_for_a_turn_that_ends_with_the_reply() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = within("the turn", world.prompt(&thread(), &surface, "background", None, CancellationToken::new())).await;
    assert_eq!(end, TurnEnd::Completed { text: "started".into(), stop_reason: Some("end_turn".into()), tool_calls: 1 });
    // The call the agent left running has a result, so the turn's rows are whole.
    assert_eq!(surface.rows()[1]["content"], "Still running in the agent's background.");

    let made = surface.rows()[0]["toolCalls"][0]["id"].clone();
    assert_eq!(made, "turn-1.b1");

    let session = world.agents.running(&thread()).expect("the session's agent");
    world.wakes(1).await;
    assert_eq!(*world.woken.0.lock().unwrap(), [thread()]);
    assert!(session.woken());

    // The wake's turn shows what has arrived and ends: it waits on nothing more of the agent.
    let reply = Surface::default();
    let wake = json!({ "role": "user", "content": WAKE_TEXT, "meta": { "source": "task-notification" } });
    let end = within("the reply's turn", world.serve(&reply, wake.clone(), Some("sess-1"), "default", CancellationToken::new())).await;
    assert_eq!(end, TurnEnd::Completed { text: "woke".into(), stop_reason: None, tool_calls: 1 });
    // The call's late result is an item of its own that names the call of the earlier turn; no id is in both turns.
    let rows = reply.rows();
    assert_eq!(rows.iter().map(|row| row["role"].as_str().unwrap_or_default()).collect::<Vec<_>>(), ["assistant", "tool", "assistant"], "{rows:?}");
    let late = &rows[0]["toolCalls"][0];
    assert_ne!(late["id"], made);
    assert_eq!((&late["name"], &late["arguments"]["resultOf"]), (&json!("antigravity_execute"), &made));
    assert_eq!((&rows[1]["toolCallId"], &rows[2]["content"]), (&late["id"], &json!("woke")));
    assert!(!session.woken());
    assert_eq!(world.logged("session/prompt"), 1, "a wake is never sent to the agent as a prompt");

    // The background call is forgotten: nothing of it is left to show, and a wake with no reply behind it shows nothing.
    let again = Surface::default();
    let end = within("the empty wake", world.serve(&again, wake, Some("sess-1"), "default", CancellationToken::new())).await;
    assert_eq!(end, TurnEnd::Completed { text: String::new(), stop_reason: None, tool_calls: 0 });
    assert!(again.rows().is_empty());
}

#[tokio::test]
async fn a_notification_that_is_not_the_agents_wake_is_sent_to_the_agent_as_a_prompt() {
    let world = World::new(&[]);
    within("the turn", world.prompt(&thread(), &Surface::default(), "background", None, CancellationToken::new())).await;
    world.wakes(1).await;
    // A reply of the agent's own is waiting for its turn when a routine's notification runs first.
    let surface = Surface::default();
    let routine = json!({ "role": "user", "content": "whoami from a routine", "meta": { "source": "task-notification" } });
    let end = within("the routine's turn", world.serve(&surface, routine, Some("sess-1"), "default", CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1"), "{end:?}");
    assert_eq!(world.logged("session/prompt"), 2);
    // The reply that waited is shown in that turn, before the prompt's answer.
    assert!(surface.rows().iter().any(|row| row["content"] == "woke"), "{:?}", surface.rows());
}

#[tokio::test]
async fn what_the_agent_sends_after_its_own_reply_was_stopped_starts_no_turn() {
    let world = World::new(&[]);
    within("the turn", world.prompt(&thread(), &Surface::default(), "selfask", None, CancellationToken::new())).await;
    world.wakes(1).await;
    // The user stops the reply's turn; the agent, answered, goes on and reports the end of a step.
    let stopped = CancellationToken::new();
    stopped.cancel();
    let reply = Surface::default();
    let wake = json!({ "role": "user", "content": WAKE_TEXT, "meta": { "source": "task-notification" } });
    let end = within("the stopped reply", world.serve(&reply, wake, Some("sess-1"), "default", stopped)).await;
    assert_eq!(end, TurnEnd::Interrupted);
    // The call the reply showed is closed.
    let rows = reply.rows();
    assert_eq!((&rows[1]["role"], &rows[1]["content"]), (&json!("tool"), &json!("Cancelled")), "{rows:?}");
    let end = within("the next turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    assert_eq!(world.woken.0.lock().unwrap().len(), 1, "the leftovers of the stopped reply asked for no turn");
}

#[tokio::test]
async fn an_agent_that_exits_in_the_middle_of_a_turn_fails_it_with_every_item_settled() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = within("the turn", world.prompt(&thread(), &surface, "die", None, CancellationToken::new())).await;
    assert!(matches!(end, TurnEnd::Failed { code: None, .. }), "{end:?}");
    let rows = surface.rows();
    assert_eq!(rows[0]["content"], "going");
    assert_eq!((&rows[1]["role"], &rows[1]["toolCallId"]), (&json!("tool"), &rows[0]["toolCalls"][0]["id"]), "{rows:?}");
    assert_eq!(rows[1]["content"], "The agent's process ended before this call did.");
    // The thread has no agent any more, and its next turn starts one.
    assert!(world.agents.running(&thread()).is_none());
    let end = within("the next turn", world.prompt(&thread(), &Surface::default(), "whoami", Some("sess-1"), CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1 resumed=true"), "{end:?}");
}

/// A turn that attaches to a session whose agent's process has already ended, everything it wrote routed, reads what was
/// left for it and fails at once as a turn whose agent exited: the stream it reads is not one nothing will ever close.
#[tokio::test]
async fn a_turn_that_attaches_after_its_agents_process_ended_fails_at_once() {
    let world = World::new(&[]);
    let session = world.agents.session(&thread(), &world.preset, world.cwd(), None, Some("RULES".into())).await.expect("the agent starts");
    session.connection.kill();
    within("the agent's exit", session.connection.exited().cancelled()).await;
    // The session leaves the agents once all its process wrote was routed: the turn attaches after that.
    within("the end of the agent's output", async {
        while world.agents.running(&thread()).is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let whoami = Ask::Prompt(vec![json!({ "type": "text", "text": "whoami" })]);
    let surface = Surface::default();
    let end = within("the turn", mixdog_acp::turn::run(&session, Arc::new(surface.clone()), whoami, world.context(CancellationToken::new()))).await;
    assert!(matches!(end, TurnEnd::Failed { code: None, .. }), "{end:?}");
    assert!(surface.rows().is_empty(), "{:?}", surface.rows());
}

#[tokio::test]
async fn a_line_of_the_agents_output_that_is_no_message_is_passed_over() {
    let world = World::new(&[]);
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "garbage", None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "fine");
}

#[tokio::test]
async fn a_model_request_the_agent_never_answers_ends_with_the_turns_stop() {
    let world = World::new(&[("FAKE_AGENT_SILENT_MODEL", "1")]);
    let cancel = CancellationToken::new();
    let surface = Surface::default();
    let input = json!({ "role": "user", "content": "whoami" });
    let turn = world.serve(&surface, input, None, "m2", cancel.clone());
    let stop = async {
        while world.logged("session/set_model") == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        cancel.cancel();
    };
    let (end, ()) = within("the stop", async { tokio::join!(turn, stop) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    assert_eq!(world.logged("session/prompt"), 0);
    // A process that holds a request nobody will answer is not kept for the next turn.
    world.all_exited().await;
    assert!(world.agents.running(&thread()).is_none());
}

#[tokio::test]
async fn a_conversation_that_holds_no_agent_session_never_continues_the_one_a_process_still_has() {
    let world = World::new(&[]);
    within("the first turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    let first = world.agents.running(&thread()).expect("the session's agent");
    // A fork, a rewind and a clear take the agent's session out of the header; the thread's process still has it.
    let surface = Surface::default();
    let input = json!({ "role": "user", "content": "whoami" });
    let end = within("the turn after", world.serve(&surface, input, None, "default", CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1 resumed=false loaded=false"), "{end:?}");
    within("the first process's exit", first.connection.exited().cancelled()).await;
    assert_eq!((world.logged("session/new"), world.logged("session/resume")), (3, 0), "the check's session, then one per conversation");
    // The new session is recorded with the conversation.
    let events = surface.events();
    assert!(events.iter().any(|event| matches!(event, Event::Header(change) if change.set.contains_key(mixdog_acp::runs::SESSION_KEY))), "{events:?}");
}

#[tokio::test]
async fn an_agent_session_that_starts_in_the_middle_of_a_conversation_is_sent_mixdogs_summary_of_it() {
    let world = World::new(&[]);
    // The route came to the agent with a conversation behind it: Mixdog's compaction summarized it, and the agent reads
    // the summary ahead of the user's message, in the first prompt of its session only.
    let surface = Surface::default();
    let end = world.ask(&surface, "whoami", Turns { summary: Some(Ok("## User\nearlier talk")), ..Turns::default() }).await;
    let lead = completed_text(&end).split_once(" lead=").expect("the lead").1;
    assert!(lead.starts_with(mixdog_agent::compact::fresh::SUMMARY_PREFIX) && lead.contains("## User\nearlier talk"), "{end:?}");
    assert!(surface.notices().is_empty(), "the stored summary's divider is all the transcript shows: {:?}", surface.notices());
    let next = Surface::default();
    let input = json!({ "role": "user", "content": "whoami" });
    let end = within("the next turn", world.serve(&next, input, Some("sess-1"), "default", CancellationToken::new())).await;
    assert!(completed_text(&end).contains(" lead= images="), "{end:?}");
    assert!(next.notices().is_empty());

    // A session with no earlier conversation is sent nothing extra and told nothing.
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = world.ask(&surface, "whoami", Turns::default()).await;
    assert!(completed_text(&end).contains(" lead= images="), "{end:?}");
    assert!(surface.notices().is_empty());
}

#[tokio::test]
async fn a_summary_that_cannot_be_made_fails_the_turn_and_the_agent_is_not_started_blind() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = world.ask(&surface, "whoami", Turns { summary: Some(Err("the summary route answered nothing")), ..Turns::default() }).await;
    assert!(
        matches!(
            &end,
            TurnEnd::Failed { message, code: None, reported: false, notice: Some(n) }
                if message == "The conversation could not be summarized for Antigravity: the summary route answered nothing"
                    && n.code == "acp-summary-failed"
                    && n.detail.as_deref() == Some("the summary route answered nothing")
        ),
        "{end:?}"
    );
    assert_eq!(world.logged("session/prompt"), 0);
    // No agent session is recorded, so the next turn makes the summary again.
    assert!(!surface.events().iter().any(|event| matches!(event, Event::Header(_))), "{:?}", surface.events());
    assert!(world.agents.running(&thread()).is_none());
}

#[tokio::test]
async fn an_agent_whose_system_prompt_takes_nothing_reads_mixdogs_prompt_in_its_first_prompt() {
    let world = World::new(&[("FAKE_AGENT_NO_APPEND", "1")]);
    let surface = Surface::default();
    let end = world.ask(&surface, "whoami", Turns::default()).await;
    assert!(completed_text(&end).contains(" append= model=") && completed_text(&end).contains(" lead=RULES images="), "{end:?}");
    // The session's record tells which prompt its agent holds: the same one is not sent again, a changed one is.
    let record = surface.events().into_iter().find_map(|event| match event {
        Event::Header(change) => change.set.get(mixdog_acp::runs::SESSION_KEY).cloned(),
        _ => None,
    });
    let record = record.expect("the agent's session is recorded");
    let stored = || Some(Stored { session_id: "sess-1".into(), prompt: record["prompt"].as_str().map(str::to_owned) });
    let input = || json!({ "role": "user", "content": "whoami" });
    let same =
        within("the next turn", world.serve_with(&Surface::default(), input(), stored(), Some("RULES"), "default", CancellationToken::new(), Turns::default()))
            .await;
    assert!(completed_text(&same).contains(" lead= images="), "{same:?}");
    world.agents.release(&thread());
    let changed = within(
        "the changed prompt",
        world.serve_with(&Surface::default(), input(), stored(), Some("NEW RULES"), "default", CancellationToken::new(), Turns::default()),
    )
    .await;
    assert!(completed_text(&changed).contains(" lead=NEW RULES images="), "{changed:?}");
}

#[tokio::test]
async fn a_prompts_images_are_sent_as_image_blocks_or_the_user_is_told_they_were_not() {
    let input = || {
        json!({ "role": "user", "content": [
            { "type": "image", "mimeType": "image/png", "data": "aW5saW5l" },
            { "type": "image", "mimeType": "image/png", "attachmentRef": "stored" },
            { "type": "text", "text": "whoami" },
        ] })
    };
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = within("the turn", world.serve(&surface, input(), None, "default", CancellationToken::new())).await;
    assert!(completed_text(&end).ends_with(" images=2"), "{end:?}");
    assert!(surface.notices().is_empty());

    let world = World::new(&[("FAKE_AGENT_NO_IMAGES", "1")]);
    let surface = Surface::default();
    let end = within("the turn", world.serve(&surface, input(), None, "default", CancellationToken::new())).await;
    assert!(completed_text(&end).ends_with(" images=0"), "{end:?}");
    assert_eq!(surface.notices(), ["2 image(s) of this message were not sent to Antigravity: Antigravity takes no images."]);
}

#[tokio::test]
async fn a_reply_that_refuses_the_account_fails_the_turn_in_the_agents_words_and_the_agent_leaves_ready() {
    let world = World::new(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let surface = Surface::default();
    let end = world.ask(&surface, "suspended", Turns::default()).await;
    let said = "This service has been disabled in this account for violation of Terms of Service.";
    assert_eq!(end, TurnEnd::Refused { message: said.into() });
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["message"]), (&json!("failed"), &json!(said)), "{agent}");
    assert!(world.agents.picker_rows().is_empty());
    // A check opens a session and sends no prompt: it does not find the account served again, and the refusal stands
    // through it, in the agent's words.
    let refused = |agent: Value| assert_eq!((&agent["state"], &agent["message"]), (&json!("failed"), &json!(said)), "{agent}");
    refused(world.checked().await);
    // It stands through a restart of the app.
    let mut world = world;
    world.restart();
    refused(world.checked().await);
    assert!(world.agents.picker_rows().is_empty());
    // A turn the agent answers ends it: a session already on the agent can still ask.
    let end = world.ask(&Surface::default(), "whoami", Turns::default()).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["message"]), (&json!("ready"), &Value::Null), "{agent}");
    world.restart();
    assert_eq!(world.checked().await["state"], "ready");
}

/// An account the agent refused is still the one signed in: it can be signed out, to sign in with another.
#[tokio::test]
async fn an_account_the_agent_refused_can_still_be_signed_out() {
    let world = World::new(&[]);
    assert_eq!(world.checked().await["canSignOut"], true);
    world.ask(&Surface::default(), "suspended", Turns::default()).await;
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["canSignOut"]), (&json!("failed"), &json!(true)), "{agent}");
    assert_eq!(within("the sign-out", world.agents.sign_out(&world.preset)).await, Ok(()));
    assert_eq!(world.checked().await["state"], "signedOut");
}

/// Where the CLI's own login opens its page in the system's browser (a system with a display it keeps), the window that
/// asked for the sign-in is told so, and opens no second tab.
#[tokio::test]
async fn a_cli_login_that_opens_the_browser_itself_tells_the_window_so() {
    let world = World::new(&[]);
    assert_eq!(world.checked().await["loginOpensBrowser"], json!(cfg!(windows) || cfg!(target_os = "macos")));
}

/// No committed row of `surface` shows the agent's notice of a failure.
fn no_notice_shown(surface: &Surface) {
    assert!(!surface.rows().iter().any(|row| row.to_string().contains('⚠')), "{:?}", surface.rows());
}

/// A reply that ends on the agent's notice of a failure of its own is no answer: the turn fails with what the notice
/// says, and the agent's state stands.
#[tokio::test]
async fn a_failure_notice_the_reply_ends_on_is_the_turns_error() {
    let world = World::new(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let surface = Surface::default();
    let failed = "failed to construct executor: plan model not specified; you must specify a valid model";
    let end = world.ask(&surface, &format!("notice {failed}"), Turns::default()).await;
    assert_eq!(end, TurnEnd::Failed { message: failed.into(), code: None, reported: true, notice: None });
    no_notice_shown(&surface);
    assert_eq!(world.agents.status()["agents"][0]["state"], "ready");
}

/// A notice that the agent's sign-in no longer holds fails the turn and signs the agent out: its row says so, and the
/// next turn's start finds it signed out, with the sign-in to offer.
#[tokio::test]
async fn an_authentication_notice_the_reply_ends_on_fails_the_turn_and_signs_the_agent_out() {
    let world = World::new(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let surface = Surface::default();
    let end = world.ask(&surface, "notice UNAUTHENTICATED (code 401)", Turns::default()).await;
    assert!(matches!(&end, TurnEnd::Failed { message, .. } if message == "UNAUTHENTICATED (code 401)"), "{end:?}");
    no_notice_shown(&surface);
    assert_eq!(world.agents.status()["agents"][0]["state"], "signedOut");
    let refusal = world.agents.selectable(&world.preset).err().expect("a signed-out agent runs no turn");
    assert_eq!(refusal.message(&world.preset), "Antigravity is signed out. Sign in to it in Settings.");
    // The refusal reaches the run as a sign-in failure, typed as a provider's authentication failure is.
    assert!(refusal.signed_out());
    let error = world.agents.failure(&world.preset, refusal.message(&world.preset), Some(-32000), json!({}), None).await;
    assert_eq!(error.provider_error.map(|detail| (detail.provider, detail.kind)), Some((world.preset.provider.clone(), "auth".to_owned())));
}

/// Drives one turn on `world.preset` through `runs::drive` (the full `serve_with_refusal` -> `Agents::failure` chain)
/// and returns its outcome together with the observed surface and outer-failover guards.
async fn drive_quota_turn(
    world: &World,
    prompt: &str,
    model: &str,
    now_ms: i64,
) -> (mixdog_core_session::session::RunOutcome, Surface, Arc<AtomicBool>, Arc<Mutex<Option<ItemCommit>>>) {
    let surface = Surface::default();
    let output_produced = Arc::new(AtomicBool::new(false));
    let defer_final = Arc::new(Mutex::new(None));
    let turns = Arc::new(Turns::default());
    let header = json!({ "cwd": world.dir.path().to_string_lossy(), "model": model }).as_object().expect("header map").clone();
    let turn = mixdog_acp::runs::AgentTurn {
        thread: thread(),
        turn: TurnId::from("turn-1"),
        header,
        input: json!({ "role": "user", "content": prompt }),
        rules: Some("RULES".into()),
        surface: Arc::new(surface.clone()),
        cancel: CancellationToken::new(),
        progress: None,
        transcript: None,
        calls: None,
        conversation: turns.clone(),
        attachments: turns,
        on_tool_result: None,
        prompt_permit: None,
        steer_port: None,
        send_now: None,
        output_produced: Some(output_produced.clone()),
        defer_final: Some(defer_final.clone()),
        compaction_guard: mixdog_agent::limits::CompactionGuard::default(),
    };
    let outcome = within("driven quota turn", mixdog_acp::runs::drive(&world.agents, &world.preset, Arc::new(move || now_ms), turn)).await;
    (outcome, surface, output_produced, defer_final)
}

/// Official `agy_acp_server` sends a CCPA quota stop as a plain text chunk plus `end_turn` with no usage. Driven through
/// `runs::drive` (the real `serve_with_refusal` -> `Agents::failure` chain), holding the chunk until turn end keeps
/// visible output, `defer_final` and `output_produced` clean so outer failover can take over:
/// - the server's own answer to `/usage` showing the model exhausted supplies its authoritative reset time;
/// - an answer that is silent about the model still classifies via the verbatim notice and parsed reset time;
/// - an answer that positively shows room for the model overrides the notice;
/// - the CLI's report is of the CLI's own sign-in, never the server's: its room overrides nothing, and it is not run;
/// - when the server cannot be asked, the verbatim notice classifies with its parsed reset time;
/// - trailing whitespace-only message or thought chunks after the notice do not flush it back into reply text.
#[tokio::test]
async fn an_official_quota_notice_fails_without_visible_output_so_fallback_can_take_over() {
    use mixdog_core_session::session::RunOutcome;

    let expected = "Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 3 days, 8 hours.";
    let now_ms = 1_700_000_000_000_i64;
    let parsed_reset_at = (now_ms + (3 * 86_400 + 8 * 3_600) * 1_000) as u64;
    let assert_clean_for_failover = |surface: &Surface, output_produced: &AtomicBool, defer_final: &Mutex<Option<ItemCommit>>| {
        assert!(
            !surface
                .events()
                .iter()
                .any(|event| matches!(event, Event::Started(_) | Event::Delta(_) | Event::ReasoningDelta(_) | Event::ReasoningDone(_) | Event::Commit(_))),
            "quota notice must emit no visible output before failover: {:?}",
            surface.events()
        );
        assert!(!output_produced.load(Ordering::SeqCst), "output_produced must stay false so outer failover runs");
        assert!(defer_final.lock().unwrap().is_none(), "defer_final must stay empty");
    };

    // The official server's own answer to `/usage`, as shipped: asked of a server of the read's own, under its sign-in.
    let server_said = |limit: &str| {
        let world = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_USAGE_TEXT", &format!("### Quota Limits\n{limit}"))], |_, _| {});
        async move {
            assert_eq!(world.checked().await["state"], "ready");
            let (outcome, surface, output_produced, defer_final) = drive_quota_turn(&world, "quotanotice", "gemini-4-neon", now_ms).await;
            assert_clean_for_failover(&surface, &output_produced, &defer_final);
            assert_eq!((world.logged("usage prompt"), world.logged("usage")), (1, 0), "the server was asked, the CLI not run: {:?}", world.log());
            outcome
        }
    };

    // 1. Authoritative exhausted answer.
    let gemini_spent = "- **Gemini Models**\n  - **Five Hour Limit Remaining:** 0% remaining (resets Jan 01, 2030, 05:00 UTC)";
    let RunOutcome::Failed(spent) = server_said(gemini_spent).await else { panic!("expected a Failed outcome") };
    assert_eq!(spent.message, expected);
    assert_eq!(spent.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    assert_eq!(spent.data["providerFacts"]["quotaExhausted"]["resetAt"], json!(1_893_474_000_000_u64));

    // 2. An answer silent about the model that ran (only the other models' group): the verbatim notice wins.
    let others_only = "- **Claude and GPT models**\n  - **Five Hour Limit Remaining:** 50% remaining (resets Jan 01, 2030, 06:00 UTC)";
    let RunOutcome::Failed(from_notice) = server_said(others_only).await else { panic!("expected a Failed outcome") };
    assert_eq!(from_notice.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    assert_eq!(from_notice.data["providerFacts"]["quotaExhausted"]["resetAt"], json!(parsed_reset_at));

    // 3. An answer positively showing remaining room for the model overrides the notice.
    let gemini_left = "- **Gemini Models**\n  - **Five Hour Limit Remaining:** 40% remaining (resets Jan 01, 2030, 05:00 UTC)";
    let RunOutcome::Failed(not_spent) = server_said(gemini_left).await else { panic!("expected a Failed outcome") };
    assert!(not_spent.provider_error.is_none(), "the server's answer with room left must win: {not_spent:?}");

    // 4. The CLI ready with a report showing room: it is the CLI's sign-in, which may be another account, so the notice
    // still classifies the server's turn (whose own answer is silent about the model) and the CLI's report is not run.
    let left = r#"{"groups":[{"buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.4,"reset_time":"2030-01-01T05:00:00Z"}]}]}"#;
    let world_left = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_USAGE", left)], |_, _| {});
    assert_eq!(world_left.checked().await["state"], "ready");
    let cli_left = world_left.agents.presets().iter().find(|p| p.id == "antigravity-cli").expect("cli preset").clone();
    assert!(matches!(within("cli look left", world_left.agents.look(&cli_left)).await, Some(Readiness::Ready { .. })));
    let (outcome, surface, output_produced, defer_final) = drive_quota_turn(&world_left, "quotanotice", "gemini-4-neon", now_ms).await;
    assert_clean_for_failover(&surface, &output_produced, &defer_final);
    let RunOutcome::Failed(other_sign_in) = outcome else { panic!("expected Failed outcome, got {outcome:?}") };
    assert_eq!(other_sign_in.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"), "{other_sign_in:?}");
    assert_eq!(other_sign_in.data["providerFacts"]["quotaExhausted"]["resetAt"], json!(parsed_reset_at));
    assert_eq!(world_left.logged("usage"), 0, "the CLI's report is not the server's account: {:?}", world_left.log());
    assert_eq!(world_left.logged("usage prompt"), 1, "the server's own answer was asked: {:?}", world_left.log());

    // 5. With a server that lists no `/usage` and no CLI, the verbatim notice classifies with its parsed reset.
    let official_only = World::official(&[("FAKE_AGENT_NO_USAGE_COMMAND", "1")]);
    assert_eq!(official_only.checked().await["state"], "ready");
    let (outcome, surface, output_produced, defer_final) = drive_quota_turn(&official_only, "quotanotice", "gemini-4-neon", now_ms).await;
    assert_clean_for_failover(&surface, &output_produced, &defer_final);
    let RunOutcome::Failed(parsed) = outcome else { panic!("expected Failed outcome, got {outcome:?}") };
    assert_eq!(parsed.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    assert_eq!(parsed.data["providerFacts"]["quotaExhausted"]["resetAt"], json!(parsed_reset_at));

    // 6. Trailing whitespace-only message and thought chunks after the notice must not flush it into reply text.
    let (outcome, surface, output_produced, defer_final) = drive_quota_turn(&official_only, "quotanoticews", "gemini-4-neon", now_ms).await;
    assert_clean_for_failover(&surface, &output_produced, &defer_final);
    let RunOutcome::Failed(ws_spent) = outcome else { panic!("expected Failed outcome, got {outcome:?}") };
    assert_eq!(ws_spent.message, expected);
    assert_eq!(ws_spent.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    assert_eq!(ws_spent.data["providerFacts"]["quotaExhausted"]["resetAt"], json!(parsed_reset_at));
}

/// When the official server hits a quota stop mid-turn after earlier work already recorded usage, the trailing quota
/// notice still fails the turn as `quota_exhausted` through `runs::drive` (enabling `continue_in_model`), keeps the
/// earlier output and usage, and does not commit the quota notice text as an assistant message.
#[tokio::test]
async fn an_official_mid_turn_quota_notice_fails_with_usage_preserved_and_notice_hidden() {
    use mixdog_core_session::session::RunOutcome;

    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let now_ms = 1_700_000_000_000_i64;
    let expected = "Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 3 days, 8 hours.";
    let (outcome, surface, _, _) = drive_quota_turn(&world, "quotanoticemid", "gemini-4-neon", now_ms).await;
    let RunOutcome::Failed(err) = outcome else { panic!("expected Failed outcome, got {outcome:?}") };
    assert_eq!(err.message, expected);
    assert_eq!(err.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    assert_eq!(err.data["providerFacts"]["quotaExhausted"]["resetAt"], json!((now_ms + (3 * 86_400 + 8 * 3_600) * 1_000) as u64));
    assert!(shown(&surface, "Working on it."), "earlier work stays committed: {:?}", surface.rows());
    assert!(!shown(&surface, "Usage Limit Reached"), "quota notice must not be committed: {:?}", surface.rows());
    let usage = surface.usage();
    assert_eq!((usage.input_tokens, usage.output_tokens), (50, 12));
}

/// The official server's quota notice streamed in pieces after a call of its own, followed by that call's late update
/// and a blank chunk, in a prompt closed as a `refusal`: the turn is a spent quota with the notice's reset, never a
/// refusal; the work before it stays, the notice is no reply, and the stop stays the route's for every session.
#[tokio::test]
async fn a_streamed_quota_notice_closed_as_a_refusal_after_tool_work_fails_as_a_spent_quota() {
    use mixdog_core_session::session::RunOutcome;

    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let now_ms = 1_700_000_000_000_i64;
    let reset_at = (now_ms + (2 * 86_400 + 19 * 3_600) * 1_000) as u64;
    let (outcome, surface, _, _) = drive_quota_turn(&world, "quotanoticesplit", "gemini-4-neon", now_ms).await;
    let RunOutcome::Failed(err) = outcome else { panic!("expected Failed outcome, got {outcome:?}") };
    assert_eq!(err.message, "Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 2 days, 19 hours.");
    assert_eq!(err.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    assert_eq!(err.data["providerFacts"]["quotaExhausted"]["resetAt"], json!(reset_at));
    assert!(shown(&surface, "Working on it."), "earlier work stays committed: {:?}", surface.rows());
    assert!(!shown(&surface, "Usage Limit"), "quota notice must not be committed: {:?}", surface.rows());
    let facts = AgentRouteFacts { inner: Arc::new(AnyCatalog), agents: world.agents.clone() };
    assert_eq!(facts.agent_quota_stop(&world.preset.provider, "gemini-4-neon").and_then(|stop| stop.info.reset_at), Some(reset_at));
}

/// The official server's quota notice streamed in pieces during an agent web search, after the search and followed by
/// its late update and a blank chunk, in a prompt closed as a `refusal`: the search fails on the spent quota, as chat
/// does, never with the notice as its answer.
#[tokio::test]
async fn a_quota_notice_streamed_in_pieces_during_an_agent_web_search_fails_it_on_the_spent_quota() {
    use mixdog_tools::web::AcpSearchBackend;
    use mixdog_tools::web::AcpSearchErrorKind;

    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let search = mixdog_acp::search::AgentWebSearch::new(world.agents.clone());
    let request = mixdog_tools::web::AcpSearchRequest {
        provider: "acp-antigravity".into(),
        model: "default".into(),
        effort: None,
        query: "quotanoticesplit".into(),
        site: None,
        locale: None,
        max_results: 5,
        context_size: "low".into(),
    };
    let err = within("the search", search.search(request, &CancellationToken::new())).await.expect_err("the search fails on the spent quota");
    assert_eq!(err.kind, AcpSearchErrorKind::Capacity, "{err:?}");
    assert!(err.message.starts_with("Usage Limit Reached") && err.message.ends_with("Your limit will reset in 2 days, 19 hours."), "{err:?}");
    assert!(world.agents.quota_stop(&world.preset.provider, "default").is_some(), "the stop is recorded");
}

/// The official server's quota notice streamed in pieces during an agent image generation, followed by a blank thought,
/// in a prompt closed with no usage: the generation fails on the spent quota, as chat does, never as a missing image.
#[tokio::test]
async fn a_quota_notice_streamed_in_pieces_during_an_agent_image_generation_fails_it_on_the_spent_quota() {
    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let image_gen = mixdog_acp::image::AgentImageGen::new(world.agents.clone());
    let request = mixdog_acp::image::AcpImageRequest {
        provider: "acp-antigravity".into(),
        prompt: "FAKE_IMG_QUOTA_SPLIT".into(),
        aspect_ratio: None,
        references: Vec::new(),
    };
    let err = within("the image", image_gen.generate(request, &CancellationToken::new())).await.expect_err("the image fails on the spent quota");
    assert_eq!(err.kind, mixdog_acp::image::AcpImageErrorKind::Capacity, "{err:?}");
    assert!(err.message.ends_with("Your limit will reset in 2 days, 19 hours."), "{err:?}");
    assert!(world.agents.quota_stop(&world.preset.provider, "default").is_some(), "the stop is recorded");
}

fn notice_search(query: &str) -> mixdog_tools::web::AcpSearchRequest {
    mixdog_tools::web::AcpSearchRequest {
        provider: "acp-antigravity".into(),
        model: "default".into(),
        effort: None,
        query: query.into(),
        site: None,
        locale: None,
        max_results: 5,
        context_size: "low".into(),
    }
}

/// An agent web search whose answer ends on the quoted quota notice, its usage streamed as an update and none in the
/// prompt's answer: the search reported its usage, so it returns its answer and citations, not a quota failure.
#[tokio::test]
async fn a_search_answer_quoting_the_quota_notice_with_its_usage_streamed_returns_its_answer_and_citations() {
    use mixdog_tools::web::AcpSearchBackend;

    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let search = mixdog_acp::search::AgentWebSearch::new(world.agents.clone());
    let reply = within("the search", search.search(notice_search("quotanoticequoted"), &CancellationToken::new())).await.expect("the search's answer");
    assert!(
        reply.answer.starts_with("[Result](https://example.com/result)") && reply.answer.ends_with("Your limit will reset in 2 days, 19 hours."),
        "{reply:?}"
    );
    assert!(reply.citations.iter().any(|source| source.url == "https://example.com/result"), "{reply:?}");
    assert!(world.agents.quota_stop(&world.preset.provider, "default").is_none(), "no stop is recorded");
}

/// A search prompt the server cancels on its own, with no usage, while the quota notice is held: a cancellation.
#[tokio::test]
async fn a_search_cancelled_by_the_server_while_the_quota_notice_is_held_is_a_cancellation() {
    use mixdog_tools::web::AcpSearchBackend;
    use mixdog_tools::web::AcpSearchErrorKind;

    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let search = mixdog_acp::search::AgentWebSearch::new(world.agents.clone());
    let err = within("the search", search.search(notice_search("quotanoticecancelled"), &CancellationToken::new())).await.expect_err("the search is cancelled");
    assert_eq!(err.kind, AcpSearchErrorKind::Cancelled, "{err:?}");
    assert!(world.agents.quota_stop(&world.preset.provider, "default").is_none(), "no stop is recorded");
}

/// An image prompt the server cancels on its own, with no usage, while the quota notice is held: a cancellation.
#[tokio::test]
async fn an_image_cancelled_by_the_server_while_the_quota_notice_is_held_is_a_cancellation() {
    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let image_gen = mixdog_acp::image::AgentImageGen::new(world.agents.clone());
    let request = mixdog_acp::image::AcpImageRequest {
        provider: "acp-antigravity".into(),
        prompt: "FAKE_IMG_QUOTA_CANCELLED".into(),
        aspect_ratio: None,
        references: Vec::new(),
    };
    let err = within("the image", image_gen.generate(request, &CancellationToken::new())).await.expect_err("the image is cancelled");
    assert_eq!(err.kind, mixdog_acp::image::AcpImageErrorKind::Cancelled, "{err:?}");
    assert!(world.agents.quota_stop(&world.preset.provider, "default").is_none(), "no stop is recorded");
}

/// An image prompt answered with a reply that quotes the quota notice at its end, its usage streamed as an update and
/// none in the prompt's answer: the reply is no quota stop, as chat and web search decide it.
#[tokio::test]
async fn an_image_reply_quoting_the_quota_notice_with_its_usage_streamed_is_no_quota_stop() {
    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let image_gen = mixdog_acp::image::AgentImageGen::new(world.agents.clone());
    let request = mixdog_acp::image::AcpImageRequest {
        provider: "acp-antigravity".into(),
        prompt: "FAKE_IMG_QUOTA_QUOTED".into(),
        aspect_ratio: None,
        references: Vec::new(),
    };
    let err = within("the image", image_gen.generate(request, &CancellationToken::new())).await.expect_err("no image was made");
    assert_ne!(err.kind, mixdog_acp::image::AcpImageErrorKind::Capacity, "{err:?}");
    assert!(world.agents.quota_stop(&world.preset.provider, "default").is_none(), "no stop is recorded");
}

/// A refusal with no notice is retried once; a quota notice answering that retry is the turn's spent quota, not a
/// second refusal.
#[tokio::test]
async fn a_quota_notice_answering_the_refusal_recovery_prompt_fails_as_a_spent_quota() {
    use mixdog_core_session::session::RunOutcome;

    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let (outcome, _, _, _) = drive_quota_turn(&world, "refusalthenquota", "gemini-4-neon", 1_700_000_000_000).await;
    let RunOutcome::Failed(err) = outcome else { panic!("expected Failed outcome, got {outcome:?}") };
    assert_eq!(err.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    assert!(err.message.starts_with("Usage Limit Reached"), "{}", err.message);
}

/// On the preset whose quota notice is known, a refusal that carries no notice stays a refusal, and records no quota stop.
#[tokio::test]
async fn a_refusal_without_the_quota_notice_stays_a_refusal() {
    use mixdog_core_session::session::RunOutcome;

    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let (outcome, _, _, _) = drive_quota_turn(&world, "stopreason_n 2 refusal", "gemini-4-neon", 1_700_000_000_000).await;
    let RunOutcome::Completed(result) = outcome else { panic!("expected Completed outcome, got {outcome:?}") };
    assert_eq!(result.termination, Some(mixdog_agent::response::Termination::Refusal));
    assert!(world.agents.quota_stop(&world.preset.provider, "gemini-4-neon").is_none());
}

/// A normal answer (`end_turn` with usage, in its answer or streamed as an update before it) that ends on the words of
/// the quota notice, streamed in pieces or as one chunk, is the reply: the turn completes with them in it, and no quota
/// stop is recorded, as web search and image generation decide it.
#[tokio::test]
async fn a_quota_notice_quoted_at_the_end_of_a_normal_answer_stays_the_reply_and_records_no_stop() {
    use mixdog_core_session::session::RunOutcome;

    for prompt in ["quotanoticequoted", "quotanoticequotedwhole", "quotanoticequotedstreamed"] {
        let world = World::official(&[]);
        assert_eq!(world.checked().await["state"], "ready");
        let (outcome, surface, _, defer_final) = drive_quota_turn(&world, prompt, "gemini-4-neon", 1_700_000_000_000).await;
        assert!(matches!(outcome, RunOutcome::Completed(_)), "{prompt}: {outcome:?}");
        // The run defers the reply's final row to its caller, which commits it.
        let reply = defer_final.lock().unwrap().as_ref().map(|row| row.body.to_string()).unwrap_or_default();
        assert!(
            reply.contains("Your limit will reset in 2 days, 19 hours.") || shown(&surface, "Your limit will reset in 2 days, 19 hours."),
            "{prompt}: the quoted words are the reply's: {reply} {:?}",
            surface.events()
        );
        assert!(world.agents.quota_stop(&world.preset.provider, "gemini-4-neon").is_none(), "{prompt}: no stop is recorded");
    }
}

/// A call of the agent's own still running when its quota stops the turn gets a result that says it was interrupted
/// and that its outcome is unknown, so a model that goes on from the turn checks it instead of taking it as done.
#[tokio::test]
async fn a_call_open_when_the_quota_stops_the_turn_is_left_as_interrupted() {
    use mixdog_core_session::session::RunOutcome;

    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let (outcome, surface, _, _) = drive_quota_turn(&world, "quotanoticeopen", "gemini-4-neon", 1_700_000_000_000).await;
    let RunOutcome::Failed(err) = outcome else { panic!("expected Failed outcome, got {outcome:?}") };
    assert_eq!(err.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    let results: Vec<String> = surface.rows().iter().filter(|row| row["role"] == "tool").map(|row| row.to_string()).collect();
    assert!(
        results.len() == 1 && results[0].contains("Interrupted:") && results[0].contains("whether it took effect is unknown"),
        "the open call is closed as interrupted: {results:?}"
    );
}

/// A chunk held as the possible start of the quota notice is the reply's when the agent cancels the prompt itself.
#[tokio::test]
async fn a_held_chunk_is_kept_when_the_agent_cancels_its_prompt() {
    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let surface = Surface::default();
    let end = world.ask(&surface, "heldagentcancel", Turns::default()).await;
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(shown(&surface, "Usage Limit"), "the held chunk is kept: {:?}", surface.rows());
}

/// After a restart the agent keeps no stop, and a session's quota stop from before it stands for the account it was met
/// by: the route's eligibility is unknown, so the session waits for the reset it recorded, or with none recorded for
/// other evidence. Leaving that account makes the route eligible, which the hop takes over any recorded reset.
#[tokio::test]
async fn after_a_restart_leaving_the_account_makes_its_stopped_routes_eligible() {
    use mixdog_core_run::run_host::hop_host::RegisteredEligibility;
    use mixdog_core_run::run_host::hop_host::RouteEligibilitySource;
    use mixdog_core_run::run_host::route_fallback::RouteEligibility;

    let world = World::new(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let eligibility = RegisteredEligibility(Arc::new(AgentRouteFacts { inner: Arc::new(AnyCatalog), agents: world.agents.clone() }));
    let provider = world.preset.provider.clone();
    for model in ["claude-opus-5-5", "default"] {
        assert_eq!(eligibility.eligibility(&provider, model, None).await, RouteEligibility::Unknown, "{model}: the stop stands for its account");
    }
    assert_eq!(within("the sign-out", world.agents.sign_out(&world.preset)).await, Ok(()));
    for model in ["claude-opus-5-5", "default"] {
        assert_eq!(eligibility.eligibility(&provider, model, None).await, RouteEligibility::Eligible, "{model}: the account it was met by is left");
    }
}

/// A quota stop the agent reported is of the account it was signed in with: signing out forgets it.
#[tokio::test]
async fn signing_the_agent_out_forgets_its_quota_stop() {
    use mixdog_core_session::session::RunOutcome;

    let prefix = "Usage Limit Reached\n\nYou have reached your current quota for this period.";
    let world = World::build(&[("FAKE_AGENT_USAGE_FAILS", "no quota read")], |preset, _| preset.quirks.quota_notice_prefix = Some(prefix.into()));
    assert_eq!(world.checked().await["state"], "ready");
    let (outcome, _, _, _) = drive_quota_turn(&world, "quotanoticesplit", "default", 1_700_000_000_000).await;
    assert!(matches!(&outcome, RunOutcome::Failed(err) if err.provider_error.as_ref().is_some_and(|d| d.kind == "quota_exhausted")), "{outcome:?}");
    assert!(world.agents.quota_stop(&world.preset.provider, "default").is_some(), "the stop is kept for the account");

    assert_eq!(within("the sign-out", world.agents.sign_out(&world.preset)).await, Ok(()));
    assert_eq!(
        world.agents.quota_stop(&world.preset.provider, "default").and_then(|stop| stop.info.reset_at),
        Some(0),
        "the stop is over for the next account: its routes read as eligible again"
    );
}

/// A quota reading that shows the model exhausted without a reset time keeps the reset the agent's notice states.
#[tokio::test]
async fn a_quota_reading_without_a_reset_keeps_the_reset_the_notice_states() {
    use mixdog_core_session::session::RunOutcome;

    let now_ms = 1_700_000_000_000_i64;
    let exhausted = "### Quota Limits\n- **Gemini Models**\n  - **Five Hour Limit Remaining:** 0% remaining";
    let world = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_USAGE_TEXT", exhausted)], |_, _| {});
    assert_eq!(world.checked().await["state"], "ready");
    let (outcome, _, _, _) = drive_quota_turn(&world, "quotanotice", "gemini-4-neon", now_ms).await;
    let RunOutcome::Failed(spent) = outcome else { panic!("expected Failed outcome, got {outcome:?}") };
    assert_eq!(world.logged("usage prompt"), 1, "the server's own reading was taken");
    let reset_at = (now_ms + (3 * 86_400 + 8 * 3_600) * 1_000) as u64;
    assert_eq!(spent.data["providerFacts"]["quotaExhausted"]["resetAt"], json!(reset_at));
    assert_eq!(world.agents.quota_stop(&world.preset.provider, "gemini-4-neon").and_then(|stop| stop.info.reset_at), Some(reset_at));
}

/// A chunk matching the official quota notice that is followed by more reply text is flushed and stays ordinary reply
/// text.
#[tokio::test]
async fn a_quota_notice_followed_by_more_text_stays_in_the_reply() {
    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let surface = Surface::default();
    let end = world.ask(&surface, "quotanoticefirst", Turns::default()).await;
    let said = completed_text(&end);
    assert!(said.contains("Usage Limit Reached") && said.ends_with("Actually continuing."), "{said:?}");
    assert!(shown(&surface, "Usage Limit Reached"), "{:?}", surface.rows());
    assert_eq!(world.logged("usage"), 0);
}

/// A reply ending on a "⚠" warning whose prompt answer carries `"usage": null` stays a reply, matching the CLI
/// warning-sign rule that only a missing `usage` field turns a trailing warning line into a failure.
#[tokio::test]
async fn a_reply_ending_on_a_warning_sign_with_null_usage_stays_a_reply() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = world.ask(&surface, "warnlastnull", Turns::default()).await;
    let said = completed_text(&end);
    assert!(said.starts_with("Done.") && said.contains("⚠ Warning: the tests were skipped."), "{said:?}");
    assert!(shown(&surface, "⚠ Warning: the tests were skipped."), "{:?}", surface.rows());
}

/// A failure is a spent quota only when the agent reported it for the prompt and the account's quota, read now, shows the
/// window of the model the agent is on exhausted: every other failure starts no CLI and stays as it is.
#[tokio::test]
async fn only_a_failure_the_agent_reported_is_checked_against_the_quota() {
    use mixdog_acp::agents::QuotaCheck;

    let full = r#"{"groups":[{"buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.0,"reset_time":"2030-01-01T05:00:00Z"}]}]}"#;
    let world = World::new(&[("FAKE_AGENT_USAGE", full)]);
    assert_eq!(world.checked().await["state"], "ready");
    let (now_ms, stop) = (1_700_000_000_000, CancellationToken::new());

    let spent = world
        .agents
        .failure(
            &world.preset,
            "limit".into(),
            None,
            json!({ "reason": "acpAgent" }),
            Some(QuotaCheck { model: "gemini-3-pro", current: None, now_ms, stop: &stop }),
        )
        .await;
    assert_eq!(spent.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    assert_eq!(spent.data["providerFacts"]["quotaExhausted"]["resetAt"], json!(1_893_474_000_000_u64));
    assert_eq!(spent.data["reason"], "acpAgent");
    assert_eq!(world.logged("usage"), 1);

    // The default route is the model the agent is on.
    let default = world
        .agents
        .failure(&world.preset, "limit".into(), None, json!({}), Some(QuotaCheck { model: "default", current: Some("gemini-3-pro"), now_ms, stop: &stop }))
        .await;
    assert_eq!(default.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    assert_eq!(default.data["providerFacts"]["quotaExhausted"]["model"], "default", "the stop names the route the session is on");
    let reads = world.logged("usage");
    let unknown =
        world.agents.failure(&world.preset, "limit".into(), None, json!({}), Some(QuotaCheck { model: "default", current: None, now_ms, stop: &stop })).await;
    assert!(unknown.provider_error.is_none(), "an agent not running is on no known model");
    assert_eq!(world.logged("usage"), reads, "and nothing is read for it");
    // Another model's window is not the route's.
    let other = world
        .agents
        .failure(&world.preset, "limit".into(), None, json!({}), Some(QuotaCheck { model: "claude-sonnet-4", current: None, now_ms, stop: &stop }))
        .await;
    assert!(other.provider_error.is_none());
    let reads = world.logged("usage");

    // A failure that was not the agent's answer starts no read.
    let plain = world.agents.failure(&world.preset, "the process ended".into(), None, json!({}), None).await;
    assert!(plain.provider_error.is_none());
    assert_eq!(world.logged("usage"), reads);

    // A stopped turn ends the read and leaves the failure as it is.
    let stopped = CancellationToken::new();
    stopped.cancel();
    let ended = world
        .agents
        .failure(&world.preset, "limit".into(), None, json!({}), Some(QuotaCheck { model: "gemini-3-pro", current: None, now_ms, stop: &stopped }))
        .await;
    assert!(ended.provider_error.is_none());

    // A read that fails leaves it as it is too.
    let failing = World::new(&[("FAKE_AGENT_USAGE_FAILS", "quota service unavailable")]);
    assert_eq!(failing.checked().await["state"], "ready");
    let unread = failing
        .agents
        .failure(&failing.preset, "limit".into(), None, json!({}), Some(QuotaCheck { model: "gemini-3-pro", current: None, now_ms, stop: &stop }))
        .await;
    assert!(unread.provider_error.is_none());
}

#[tokio::test]
async fn acp_timeout_failure_is_classified_as_transient_timeout() {
    let world = World::new(&[]);
    let timed_out = world.agents.failure(&world.preset, "The operation was aborted due to timeout".into(), None, json!({ "reason": "acpAgent" }), None).await;
    let detail = timed_out.provider_error.expect("timeout failure must carry provider_error");
    assert_eq!(detail.provider, world.preset.provider);
    assert_eq!(detail.kind, "transient");
    assert_eq!(timed_out.data["providerFacts"]["code"], json!("ETIMEDOUT"));

    let rate_limited = world.agents.failure(&world.preset, "HTTP 429 rate_limit_exceeded".into(), None, json!({ "reason": "acpAgent" }), None).await;
    assert_eq!(rate_limited.provider_error.as_ref().map(|d| d.kind.as_str()), Some("rate_limited"));

    let expired = world.agents.failure(&world.preset, "HTTP 401 unauthorized: access token expired".into(), None, json!({ "reason": "acpAgent" }), None).await;
    assert_eq!(expired.provider_error.as_ref().map(|d| d.kind.as_str()), Some("auth"));

    let network = world.agents.failure(&world.preset, "connect ECONNREFUSED 127.0.0.1:443".into(), None, json!({ "reason": "acpAgent" }), None).await;
    assert_eq!(network.provider_error.as_ref().map(|d| d.kind.as_str()), Some("transient"));
    assert_eq!(network.data["providerFacts"]["code"], json!("ECONNREFUSED"));
}

/// A turn whose agent no longer holds its session (it answers the prompt that the session is not found, or tells of it
/// in a notice) leaves that session behind: its process ends, the conversation stops naming it, and the next turn
/// starts a new one with the conversation handed over, as after a compaction.
#[tokio::test]
async fn a_lost_session_is_left_behind_and_the_next_turn_starts_a_new_one_on_the_summary() {
    for (word, said) in [("lost", "Session not found: sess-9"), ("notice Failed to rebuild agent", "Failed to rebuild agent")] {
        let world = World::new(&[]);
        let surface = Surface::default();
        let input = json!({ "role": "user", "content": word });
        let end =
            within("the turn", world.serve_with(&surface, input, Some(held("sess-9")), Some("RULES"), "default", CancellationToken::new(), Turns::default()))
                .await;
        assert!(matches!(&end, TurnEnd::Failed { message, .. } if message == said), "{word}: {end:?}");
        let changes: Vec<_> = surface.events().into_iter().filter_map(|event| if let Event::Header(change) = event { Some(change) } else { None }).collect();
        assert_eq!(changes.last().map(|change| change.unset.clone()), Some(vec![mixdog_acp::runs::SESSION_KEY.to_owned()]), "{word}");
        assert!(world.agents.running(&thread()).is_none(), "{word}: the process that held the lost session ended");

        let surface = Surface::default();
        let end = world.ask(&surface, "whoami", Turns { summary: Some(Ok("## User\nearlier talk")), ..Turns::default() }).await;
        let answered = completed_text(&end);
        assert!(answered.contains(" resumed=false") && answered.contains("## User\nearlier talk"), "{word}: {answered}");
    }
}

/// Whether a committed row of `surface` holds `text`.
fn shown(surface: &Surface, text: &str) -> bool {
    surface.rows().iter().any(|row| row.to_string().contains(text))
}

/// A chunk in the form of the agent's notice of a failure that the agent goes on after is the reply's, and shown.
#[tokio::test]
async fn a_warning_sign_followed_by_more_text_stays_in_the_reply() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = world.ask(&surface, "warnfirst", Turns::default()).await;
    let said = completed_text(&end);
    assert!(said.contains("⚠ Model produced invalid output.") && said.ends_with("four"), "{said:?}");
    assert!(shown(&surface, "⚠ Model produced invalid output."), "{:?}", surface.rows());
}

/// A reply that ends on a "⚠" warning and is answered with usage is a reply: only the agent's own notice closes a
/// prompt with no usage.
#[tokio::test]
async fn a_reply_ending_on_a_warning_sign_with_usage_is_a_reply() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = world.ask(&surface, "warnlast", Turns::default()).await;
    let said = completed_text(&end);
    assert!(said.starts_with("Done.") && said.contains("⚠ Warning: the tests were skipped."), "{said:?}");
    assert!(shown(&surface, "⚠ Warning: the tests were skipped."), "{:?}", surface.rows());
}

/// The agent's word that the account may not use it, told as its notice of a failure, refuses the turn in those words
/// and is the agent's state, as the same words in a whole reply are.
#[tokio::test]
async fn an_account_refusal_told_as_a_notice_refuses_the_turn_and_is_the_agents_state() {
    let world = World::new(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let surface = Surface::default();
    let said = "This service has been disabled in this account for violation of Terms of Service.";
    let end = world.ask(&surface, &format!("notice {said}"), Turns::default()).await;
    assert_eq!(end, TurnEnd::Refused { message: said.into() });
    no_notice_shown(&surface);
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["message"]), (&json!("failed"), &json!(said)), "{agent}");
}

/// A session with nobody to approve (a routine, an unattended run) refuses what the agent asks to do, as it refuses
/// Mixdog's own calls there, and says so: a command the session's gate would ask about, and work of a kind the gate
/// never judges, alike.
#[tokio::test]
async fn a_session_with_nobody_to_approve_refuses_the_agents_own_calls() {
    let (world, tools) = handing(&[]);
    for (word, judged) in [("askrun ls", true), ("permission delete_file", false)] {
        let surface = Surface::default();
        let calls = judged.then(|| tools.calls(&surface));
        let end = within("the turn", world.prompt_with(&thread(), &surface, word, None, CancellationToken::new(), calls)).await;
        assert_eq!(completed_text(&end), "option:no", "{word}");
        let notices = surface.notices();
        assert!(notices.len() == 1 && notices[0].ends_with("was not allowed: this session has nobody to approve it."), "{word}: {notices:?}");
    }
}

#[tokio::test]
async fn a_sign_in_that_succeeds_ends_a_standing_refusal_of_the_account() {
    let world = World::new(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    world.ask(&Surface::default(), "suspended", Turns::default()).await;
    assert_eq!(world.checked().await["state"], "failed");
    // What the account flows run once the agent's sign-in program ended signed in: the CLI opens a session, so the
    // sign-in is held, and the account the user signed in with is not held to the refusal.
    let settled = within("the sign-in's settle", (world.agents.settle_login(&world.preset))(true)).await;
    assert_eq!(settled, Ok(true));
    assert_eq!(world.agents.status()["agents"][0]["state"], "ready");
}

/// The quota of the signed-in account is the CLI's own report, asked only of a CLI found ready and never of one that
/// is off or signed out; a report the CLI fails is told in its words.
#[tokio::test]
async fn a_ready_clis_quota_report_is_read_and_one_that_is_off_or_signed_out_is_not_asked() {
    let world = World::new(&[]);
    assert!(!world.agents.reports_usage(&world.preset), "nothing was checked yet");
    assert_eq!(within("the report", world.agents.usage(&world.preset)).await, None);
    assert_eq!(world.checked().await["state"], "ready");
    assert!(world.agents.reports_usage(&world.preset));
    let report = within("the report", world.agents.usage(&world.preset)).await.expect("a ready CLI is asked").expect("the report");
    let buckets: Vec<(&str, f64)> = report["groups"][0]["buckets"]
        .as_array()
        .expect("buckets")
        .iter()
        .map(|b| (b["id"].as_str().unwrap(), b["remaining_fraction"].as_f64().unwrap()))
        .collect();
    assert_eq!(buckets, [("gemini-weekly", 0.75), ("gemini-5h", 0.5)]);
    assert_eq!(world.logged("usage"), 1);

    let signed_out = World::new(&[("FAKE_AGENT_SIGNED_OUT", "1")]);
    assert_eq!(signed_out.checked().await["state"], "signedOut");
    assert!(!signed_out.agents.reports_usage(&signed_out.preset));
    assert_eq!(within("the report", signed_out.agents.usage(&signed_out.preset)).await, None);
    assert_eq!(signed_out.logged("usage"), 0);

    let failing = World::new(&[("FAKE_AGENT_USAGE_FAILS", "quota service unavailable")]);
    assert_eq!(failing.checked().await["state"], "ready");
    assert_eq!(within("the report", failing.agents.usage(&failing.preset)).await, Some(Err("quota service unavailable".into())));
}

#[tokio::test]
async fn a_call_of_the_agents_own_whose_title_names_a_mixdog_tool_is_asked_on_a_card() {
    let (world, tools) = handing(&[]);
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": false })));
    let end = within("the turn", world.prompt_with(&thread(), &surface, "titled", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:no");
    // The call is the agent's own command, whatever its title says: the session's permissions judge it as a command,
    // what they ask about is asked on the call's own card, and its row is the agent's call.
    let asks = surface.0.asks.lock().unwrap().clone();
    let args = json!({ "CommandLine": "ls mcp_mixdog_read", "title": "ls mcp_mixdog_read" });
    assert_eq!(asks.iter().map(|ask| (ask.tool.as_deref(), &ask.payload["args"])).collect::<Vec<_>>(), [(Some("antigravity_execute"), &args)]);
    assert_eq!(*tools.seen.lock().unwrap(), ["judge shell"]);
    assert_eq!(surface.rows()[0]["toolCalls"][0]["name"], "shell");
    assert!(tools.ran.lock().unwrap().is_empty(), "no tool of the session ran");

    // The agent's question about a call of a tool the session's server lists, told by the call's own name, is answered
    // for that one call without the user: the tool's own pipeline asks what it must.
    let surface = Surface::default();
    let end = within("the turn", world.prompt_with(&thread(), &surface, "asktool read", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:once");
    assert!(surface.0.asks.lock().unwrap().is_empty() && cards(&surface).is_empty(), "{:?}", surface.rows());
    // One that names a tool the server does not list is the user's to answer: with nobody to ask, it is refused.
    let surface = Surface::default();
    let end = within("the turn", world.prompt_with(&thread(), &surface, "asktool nothing", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:no");
    assert_eq!(surface.0.asks.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn the_agents_lasting_option_is_sent_only_for_the_users_own_lasting_approval() {
    let (world, tools) = handing(&[]);
    // The user allowed once, or for the session: the agent's option for one call.
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true, "remember": "always" })));
    let end = within("the turn", world.prompt(&thread(), &surface, "permission", None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "option:always");
    world.agents.release(&thread());

    // The agent offers no option for one call: the user is asked, and told the approval lasts. Nothing of the agent's
    // own is answered for longer on the user's behalf.
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let end = within("the turn", world.prompt_with(&thread(), &surface, "lasting", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:always");
    let asks = surface.0.asks.lock().unwrap().clone();
    assert_eq!(asks.len(), 1);
    assert_eq!((&asks[0].payload["lastingOnly"], &asks[0].remember), (&json!(true), &vec![mixdog_protocol::ApprovalRemember::Always]));
    // A Mixdog tool is judged by its own pipeline at every call: the agent is told yes for good, and nobody is asked.
    let surface = Surface::default();
    let end = within("the turn", world.prompt_with(&thread(), &surface, "lasting read", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:always");
    assert!(surface.0.asks.lock().unwrap().is_empty() && cards(&surface).is_empty(), "{:?}", surface.rows());
    let surface = Surface::default();
    let end = within("the turn", world.prompt(&thread(), &surface, "lasting", None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "option:no", "a session with no approval surface refuses, never with the lasting option");
}

#[tokio::test]
async fn an_agent_that_never_connects_to_the_sessions_tool_server_is_told_of_once() {
    let (world, _tools) = handing(&[("FAKE_AGENT_NO_MCP", "1")]);
    let surface = Surface::default();
    world.ask(&surface, "whoami", Turns::default()).await;
    assert_eq!(
        surface.notices(),
        ["Antigravity did not take Mixdog's tools: it never connected to the session's tool server, and works with its own tools only."]
    );
    let next = Surface::default();
    let input = json!({ "role": "user", "content": "whoami" });
    within("the next turn", world.serve(&next, input, Some("sess-1"), "default", CancellationToken::new())).await;
    assert!(next.notices().is_empty());

    // An agent that connected is told nothing, whether it connected while it opened the session or after that.
    let either: [&[(&str, &str)]; 2] = [&[], &[("FAKE_AGENT_LATE_MCP", "1")]];
    for settings in either {
        let (world, _tools) = handing(settings);
        let surface = Surface::default();
        world.ask(&surface, "whoami", Turns::default()).await;
        assert!(surface.notices().is_empty(), "{settings:?}: {:?}", surface.notices());
    }
}

#[tokio::test]
async fn unconnected_tools_notice_follows_unmarked_reply_with_and_without_defer_final() {
    // 1. With defer_final (outer loop): reply flushes unmarked BEFORE the unconnected notice, leaving the slot empty.
    let (world, _tools) = handing(&[("FAKE_AGENT_NO_MCP", "1")]);
    let surface = Surface::default();
    let defer_slot = Arc::new(Mutex::new(None));
    let turns = Arc::new(Turns::default());
    let request = TurnRequest {
        thread: thread(),
        cwd: world.cwd(),
        stored: None,
        rules: Some("RULES".to_owned()),
        input: json!({ "role": "user", "content": "whoami" }),
        conversation: turns.clone(),
        attachments: turns,
        last_context_tokens: None,
        context_window: None,
    };
    let context = TurnContext { defer_final: Some(defer_slot.clone()), ..world.context(CancellationToken::new()) };
    let end = within("deferred unconnected turn", mixdog_acp::runs::serve(&world.agents, &world.preset, request, Arc::new(surface.clone()), context)).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    assert!(defer_slot.lock().unwrap().is_none(), "unconnected turn must flush its deferred reply before emitting the notice");
    let events = surface.events();
    let reply_pos = events.iter().position(|e| matches!(e, Event::Commit(item) if item.role.as_deref() == Some("assistant"))).expect("assistant reply commit");
    let notice_pos =
        events.iter().position(|e| matches!(e, Event::Notice(text) if text.contains("did not take Mixdog's tools"))).expect("unconnected tools notice");
    assert!(reply_pos < notice_pos, "unconnected notice must follow the assistant reply: {events:?}");
    assert!(surface.0.final_commits.lock().unwrap().is_empty(), "reply followed by unconnected notice must not be marked turnFinal");

    // 2. Without defer_final (direct serve): first turn commits unmarked BEFORE notice; next turn (no notice) marks turnFinal.
    let (world, _tools) = handing(&[("FAKE_AGENT_NO_MCP", "1")]);
    let first = Surface::default();
    world.ask(&first, "whoami", Turns::default()).await;
    let first_events = first.events();
    let first_reply =
        first_events.iter().position(|e| matches!(e, Event::Commit(item) if item.role.as_deref() == Some("assistant"))).expect("first assistant reply");
    let first_notice =
        first_events.iter().position(|e| matches!(e, Event::Notice(text) if text.contains("did not take Mixdog's tools"))).expect("first unconnected notice");
    assert!(first_reply < first_notice, "direct serve unconnected notice must follow the assistant reply: {first_events:?}");
    assert!(first.0.final_commits.lock().unwrap().is_empty(), "direct serve reply followed by notice must not be marked turnFinal");

    let second = Surface::default();
    let input = json!({ "role": "user", "content": "whoami" });
    within("second turn", world.serve(&second, input, Some("sess-1"), "default", CancellationToken::new())).await;
    assert!(second.notices().is_empty());
    assert_eq!(second.0.final_commits.lock().unwrap().len(), 1, "turn with no trailing notice marks its reply turnFinal");
}

#[tokio::test]
async fn what_the_agent_queued_for_a_turn_that_did_not_start_is_answered_and_none_carries_over() {
    let world = World::new(&[]);
    within("the turn", world.prompt(&thread(), &Surface::default(), "selfask", None, CancellationToken::new())).await;
    world.wakes(1).await;
    // The wake's turn failed at its start: the permission request the agent queued for it is answered there.
    world.agents.unrun(&thread(), "the turn's settings could not be reconciled").await;
    // The agent, answered, goes on with the reply it began; the client has read all of it before the next prompt.
    world.logs("leftover read").await;
    // The next prompt's turn has neither the request, nor the call it was about, nor what the agent said after it.
    let surface = Surface::default();
    let end = within("the next turn", world.prompt(&thread(), &surface, "whoami", None, CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1"), "{end:?}");
    assert!(surface.0.asks.lock().unwrap().is_empty());
    assert!(cards(&surface).is_empty(), "{:?}", surface.rows());
}

#[tokio::test]
async fn a_turn_whose_start_fails_after_the_agents_session_is_open_answers_what_the_agent_queued() {
    let world = World::new(&[]);
    within("the turn", world.prompt(&thread(), &Surface::default(), "selfask", None, CancellationToken::new())).await;
    world.wakes(1).await;
    // The next prompt's turn finds the agent's session and fails where the route's model is chosen.
    let surface = Surface::default();
    let input = json!({ "role": "user", "content": "whoami" });
    let end = within("the failed start", world.serve(&surface, input, Some("sess-1"), "refused", CancellationToken::new())).await;
    assert!(matches!(&end, TurnEnd::Failed { message, .. } if message.contains("Unknown model ID: refused")), "{end:?}");
    assert_eq!(world.logged("session/prompt"), 1, "the turn never reached the agent");
    // The agent goes on only once its permission request is answered: it was, by the start that failed.
    world.logs("leftover read").await;
    let next = Surface::default();
    let end = within("the next turn", world.prompt(&thread(), &next, "whoami", None, CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1"), "{end:?}");
    assert!(next.0.asks.lock().unwrap().is_empty() && cards(&next).is_empty(), "{:?}", next.rows());
}

/// The spinner reads an agent's turn as it reads a turn of the loop: running a tool while a call runs, waiting for
/// approval only while an approval is open, back with the agent once the calls are over, and streaming while it writes.
#[tokio::test]
async fn the_spinner_follows_an_agents_turn_through_its_calls_its_approval_and_its_text() {
    let (world, tools) = handing(&[]);
    let marks = |surface: &Surface| -> Vec<CallMark> {
        let marks = surface.events().into_iter().filter_map(|event| match event {
            Event::Mark(mark) => Some(mark),
            _ => None,
        });
        marks.collect()
    };
    // A call of the agent's own that asks the user, then the agent's text.
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let end = within("the turn", world.prompt(&thread(), &surface, "permission", None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "option:once");
    assert_eq!(marks(&surface), [CallMark::ToolCall, CallMark::ToolApproval, CallMark::ToolCall, CallMark::ToolPhaseCompleted, CallMark::Streaming]);
    // A call of a Mixdog tool, which asks nothing, then the agent's text.
    let surface = Surface::default();
    let end = tools.prompt(&world, &surface, "tool read {}").await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    assert_eq!(marks(&surface), [CallMark::ToolCall, CallMark::ToolPhaseCompleted, CallMark::Streaming]);
}

#[tokio::test]
async fn a_stop_between_the_two_rows_of_a_late_result_still_leaves_the_call_its_result() {
    let world = World::new(&[]);
    within("the turn", world.prompt(&thread(), &Surface::default(), "background", None, CancellationToken::new())).await;
    world.wakes(1).await;
    // The wake's turn shows the background call's result: its own surface refuses the result's row and the turn is
    // stopped in that moment.
    let reply = Surface::default();
    let cancel = CancellationToken::new();
    *reply.0.stops_at_result.lock().unwrap() = Some(cancel.clone());
    let wake = json!({ "role": "user", "content": WAKE_TEXT, "meta": { "source": "task-notification" } });
    within("the reply's turn", world.serve(&reply, wake, Some("sess-1"), "default", cancel)).await;
    let rows = reply.rows();
    let call = rows[0]["toolCalls"][0]["id"].clone();
    assert!(call.is_string() && rows.iter().any(|row| row["role"] == "tool" && row["toolCallId"] == call), "the stored call has no result: {rows:?}");
}

/// The names of the calls the turn's rows make.
fn cards(surface: &Surface) -> Vec<String> {
    let rows = surface.rows();
    let calls = rows.iter().filter_map(|row| row["toolCalls"].as_array()).flatten();
    calls.filter_map(|call| call["name"].as_str().map(str::to_owned)).collect()
}

/// A catalog that knows every provider and says yes to everything asked of one.
struct AnyCatalog;

#[async_trait]
impl RouteFacts for AnyCatalog {
    fn is_known(&self, _: &str, _: &serde_json::Map<String, Value>) -> bool {
        true
    }
    async fn ensure_ready(&self, _: &serde_json::Map<String, Value>, _: &str) -> Result<(), String> {
        Ok(())
    }
    fn model_meta(&self, _: &str, _: &str) -> Value {
        Value::Null
    }
    fn window_meta(&self, _: &str, _: &str, _: &Value) -> Option<Value> {
        None
    }
    fn catalog_knows(&self, _: &str, _: &str) -> bool {
        true
    }
    fn fast_capable(&self, _: &str, _: &Value, _: Option<&str>, _: &Value) -> bool {
        true
    }
    fn ultrafast_capable(&self, _: &str, _: &Value) -> bool {
        true
    }
}

#[tokio::test]
async fn a_route_on_an_agent_is_saved_as_a_providers_and_picked_only_while_the_agent_can_run() {
    let world = World::new(&[("FAKE_AGENT_SIGNED_OUT", "1")]);
    let facts = AgentRouteFacts { inner: Arc::new(AnyCatalog), agents: world.agents.clone() };
    let config = serde_json::Map::new();
    // Signed out: a route saved on the agent is still the agent's, and picking it now is refused with its state.
    assert_eq!(world.checked().await["state"], "signedOut");
    assert!(facts.is_known("acp-antigravity-cli", &config));
    let refused = facts.ensure_ready(&config, "acp-antigravity-cli").await.expect_err("a signed-out agent was picked");
    assert!(refused.contains("Antigravity"), "{refused}");

    let world = World::new(&[]);
    world.checked().await;
    let facts = AgentRouteFacts { inner: Arc::new(AnyCatalog), agents: world.agents.clone() };
    assert!(facts.is_known("acp-antigravity-cli", &config));
    assert_eq!(facts.ensure_ready(&config, "acp-antigravity-cli").await, Ok(()));
    assert!(!facts.fast_capable("acp-antigravity-cli", &Value::Null, None, &Value::Null) && facts.fast_capable("openai", &Value::Null, None, &Value::Null));
    // No row of the agent is marked for a session alone: it is saved wherever a provider's model is.
    assert!(world.agents.picker_rows().iter().all(|row| row.get("sessionOnly").is_none()));
}

#[tokio::test]
async fn route_facts_refuses_an_out_of_scope_agent_model_during_readiness() {
    let world = World::build(&[], |preset, _| {
        preset.quirks.model_scope = mixdog_acp::preset::ModelScope::OnlyPrefixes(vec!["gem-".into()]);
        preset.quirks.runs_default = false;
    });
    world.checked().await;
    let facts = AgentRouteFacts { inner: Arc::new(AnyCatalog), agents: world.agents.clone() };
    let config = serde_json::Map::new();
    let refused =
        facts.ensure_route_ready(&config, "acp-antigravity-cli", "claude-opus-5-5").await.expect_err("out-of-scope model must be refused during readiness");
    assert!(refused.contains("claude-opus-5-5"), "{refused}");
    assert!(facts.ensure_route_ready(&config, "acp-antigravity-cli", "").await.is_err());
    assert_eq!(facts.ensure_route_ready(&config, "acp-antigravity-cli", "gem-pro").await, Ok(()));
}

/// The settings value names the plan the agent reports for the signed-in account, and the agent is signed out with
/// the protocol's `logout`: its running session ends and it reads signed out until a sign-in.
#[tokio::test]
async fn an_agent_tells_its_accounts_plan_and_is_signed_out_with_the_protocols_logout() {
    let world = World::new(&[("FAKE_AGENT_PLAN", "Google AI Ultra")]);
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["plan"], &agent["canSignOut"]), (&json!("ready"), &json!("Google AI Ultra"), &json!(true)));
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert!(matches!(end, TurnEnd::Completed { .. }));
    assert!(world.agents.running(&thread()).is_some());

    assert_eq!(within("the sign-out", world.agents.sign_out(&world.preset)).await, Ok(()));
    assert_eq!(world.logged("logout"), 1);
    assert!(world.agents.running(&thread()).is_none(), "a session that ran under the account outlived its sign-out");
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["plan"], &agent["canSignOut"]), (&json!("signedOut"), &Value::Null, &json!(false)));
    // Signed out, there is nothing to sign out of.
    assert!(within("the second sign-out", world.agents.sign_out(&world.preset)).await.is_err());

    // An agent that does not advertise the method is not asked for it.
    let fixed = World::new(&[("FAKE_AGENT_NO_LOGOUT", "1")]);
    assert_eq!(fixed.checked().await["canSignOut"], false);
    assert_eq!(within("the refused sign-out", fixed.agents.sign_out(&fixed.preset)).await, Err("Antigravity offers no sign-out.".to_owned()));
    assert_eq!(fixed.logged("logout"), 0);
}

/// A model the agent lists at several tiers is one row whose tiers are its efforts, as a provider's row states its
/// own, and a route's effort selects the agent's model id that is run.
#[tokio::test]
async fn a_model_the_agent_lists_at_several_tiers_is_one_row_and_the_routes_effort_picks_what_is_run() {
    let models = r#"[{"modelId":"gem-low","name":"Gem (Low)"},{"modelId":"gem-high","name":"Gem (High)"},{"modelId":"solo","name":"Solo"}]"#;
    let world = World::new(&[("FAKE_AGENT_MODELS", models)]);
    let agent = world.checked().await;
    assert_eq!(agent["models"], json!([{ "id": "gem", "name": "Gem" }, { "id": "solo", "name": "Solo" }]));
    let rows = world.agents.picker_rows();
    let row = |id: &str| rows.iter().find(|row| row["id"] == id).cloned().expect("the model's row");
    assert_eq!(rows.iter().map(|row| row["id"].as_str().unwrap()).collect::<Vec<_>>(), ["gem", "solo"]);
    let gem = row("gem");
    assert_eq!((&gem["display"], &gem["modelName"], gem.get("defaultEffort")), (&json!("Antigravity · Gem"), &json!("Gem"), None));
    assert_eq!(gem["effortOptions"].as_array().expect("efforts").iter().map(|item| item["value"].as_str().unwrap()).collect::<Vec<_>>(), ["low", "high"]);
    assert!(!gem["notApplicable"].as_array().unwrap().contains(&json!("effort")));
    // A model the agent lists once has no effort to choose.
    assert!(row("solo").get("effortOptions").is_none() && row("solo")["notApplicable"].as_array().unwrap().contains(&json!("effort")));
    // The row a route on the model resolves to is the picker's.
    assert_eq!(world.agents.model_row(&world.preset, "gem"), gem);

    let run = |effort: Option<&'static str>| {
        let turns = Arc::new(Turns::default());
        let input = json!({ "role": "user", "content": "whoami" });
        let request = TurnRequest {
            thread: thread(),
            cwd: world.cwd(),
            stored: None,
            rules: Some("RULES".to_owned()),
            input,
            conversation: turns.clone(),
            attachments: turns,
            last_context_tokens: None,
            context_window: None,
        };
        let context = TurnContext { model: "gem".to_owned(), effort: effort.map(str::to_owned), ..world.context(CancellationToken::new()) };
        mixdog_acp::runs::serve(&world.agents, &world.preset, request, Arc::new(Surface::default()), context)
    };
    let end = within("the turn at low", run(Some("low"))).await;
    assert!(completed_text(&end).contains(" model=gem-low "), "{end:?}");
    let end = within("the turn with no effort", run(None)).await;
    assert!(completed_text(&end).contains(" model=gem-high "), "{end:?}");
}

/// The model list's catalog half: no rows of its own.
struct NoCatalogRows;

#[async_trait]
impl mixdog_core_api::DomainService for NoCatalogRows {
    fn methods(&self) -> &'static [&'static str] {
        &["model/list"]
    }
    async fn call(&self, _: mixdog_core_api::CoreRequest) -> Result<mixdog_core_api::Reply, mixdog_core_api::CoreError> {
        Ok(mixdog_core_api::Reply::Value(json!({ "models": [] })))
    }
    fn notify(&self, _: mixdog_core_api::ids::Method, _: Value, _: mixdog_core_api::ids::ConnectionId) -> mixdog_core_api::service::Admit {
        mixdog_core_api::service::Admit::Accepted
    }
}

/// An agent's model rows carry the favourite and hidden marks saved for them, under a provider row's keys, and name
/// the model and its agent apart.
#[tokio::test]
async fn an_agents_model_rows_carry_the_marks_saved_for_them_as_a_providers_rows_do() {
    use mixdog_core_api::DomainService as _;
    let world = World::new(&[]);
    world.checked().await;
    let ids: Vec<String> = world.agents.picker_rows().iter().filter_map(|row| row["id"].as_str().map(str::to_owned)).collect();
    let (starred, hidden) = (ids[0].clone(), ids[1].clone());
    let saved = json!({ format!("acp-antigravity-cli/{starred}"): { "favorite": true }, format!("acp-antigravity-cli/{hidden}"): { "hidden": true } });
    let list = mixdog_acp::routes::AgentModelList {
        inner: Arc::new(NoCatalogRows),
        agents: world.agents.clone(),
        settings: Arc::new(move || saved.as_object().cloned().unwrap_or_default()),
    };
    let request = mixdog_core_api::CoreRequest {
        method: mixdog_core_api::ids::Method("model/list"),
        params: json!({}),
        op: None,
        ctx: mixdog_core_api::CallContext::internal("test"),
    };
    let mixdog_core_api::Reply::Value(read) = list.call(request).await.expect("the list") else { panic!("the list is a value") };
    let row = |id: &str| read["models"].as_array().expect("rows").iter().find(|row| row["id"] == id).cloned().expect("the model's row");
    assert_eq!((&row(&starred)["favorite"], &row(&starred)["savedHidden"]), (&json!(true), &Value::Null));
    assert_eq!((&row(&hidden)["favorite"], &row(&hidden)["savedHidden"]), (&Value::Null, &json!(true)));
    assert_eq!(row(&starred)["agentLabel"], "Antigravity");
    assert_eq!(row(&starred)["display"], format!("Antigravity · {}", row(&starred)["modelName"].as_str().expect("the model's own name")));
}

#[tokio::test]
async fn the_agent_reads_files_of_the_sessions_folder_and_no_others() {
    let world = World::new(&[]);
    let inside = world.dir.path().join("note.txt");
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), &format!("read {}", inside.display()), None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "read:hello\nsecond line\n");
    // Outside by its name, by a step back out of the folder, and by a link inside the folder that leads out of it.
    let elsewhere = tempfile::tempdir().expect("another folder");
    #[allow(clippy::disallowed_methods, reason = "a test writes the file its agent must not read")]
    std::fs::write(elsewhere.path().join("secret.txt"), "not yours").expect("the outside file");
    let link = world.dir.path().join("link");
    link_folder(&link, elsewhere.path());
    let refused = [
        elsewhere.path().join("secret.txt"),
        world.dir.path().join("..").join(elsewhere.path().file_name().expect("the folder's name")).join("secret.txt"),
        link.join("secret.txt"),
    ];
    for outside in refused {
        let end =
            within("the turn", world.prompt(&thread(), &Surface::default(), &format!("read {}", outside.display()), None, CancellationToken::new())).await;
        assert!(completed_text(&end).starts_with("error:") && completed_text(&end).contains("outside the session's folder"), "{}: {end:?}", outside.display());
    }
}

#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "a test makes the folder and the file its agent reads")]
async fn the_file_a_read_opens_is_the_resolved_place_that_was_checked() {
    let world = World::new(&[]);
    // A link inside the session's folder to another place inside it: allowed, and read where it leads.
    let real = world.dir.path().join("real");
    std::fs::create_dir(&real).expect("the folder");
    std::fs::write(real.join("inner.txt"), "through the link").expect("the file");
    let alias = world.dir.path().join("alias");
    link_folder(&alias, &real);
    let asked = alias.join("inner.txt");
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), &format!("read {}", asked.display()), None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "read:through the link");
    let resolved = std::fs::canonicalize(real.join("inner.txt")).expect("the resolved place");
    assert_eq!(*world.opened.lock().unwrap(), [resolved], "the read opened the place the check resolved, not the name the agent gave");
}

/// A turn's answer is the last text it committed, whichever row took it: a report the agent wrote ahead of a last call
/// of its own is what the turn ends with, as it is for a reply that ends on text.
#[tokio::test]
async fn a_report_written_ahead_of_the_agents_last_call_is_the_turns_answer() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = within("the turn", world.prompt(&thread(), &surface, "report", None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "The report.");
    let rows = surface.rows();
    assert_eq!((&rows[0]["content"], &rows[0]["toolCalls"][0]["id"]), (&json!("The report."), &json!("turn-1.r1")), "{rows:?}");
}

/// What an agent's reply streams is written to the turn's progress record as it arrives, ahead of the row that later
/// holds it, as the loop's run writes its own: a restart restores the reply streamed up to it.
#[tokio::test]
async fn an_agents_streamed_reply_is_written_to_the_turns_progress_record_ahead_of_its_row() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = world.hang_until_stopped(&surface).await;
    assert_eq!(end, TurnEnd::Interrupted);
    let events = surface.events();
    let drafted = events.iter().position(|event| matches!(event, Event::Draft(body) if body["text"] == "working")).expect("the reply was recorded");
    let row = events.iter().position(|event| matches!(event, Event::Commit(item) if item.body["content"] == "working")).expect("the reply's row");
    assert!(drafted < row, "the record is written ahead of the row: {events:?}");
}

#[tokio::test]
async fn a_call_whose_row_the_session_did_not_take_is_given_no_result() {
    let world = World::new(&[]);
    let surface = Surface::default();
    surface.0.refuses_calls.store(true, Ordering::SeqCst);
    let end = within("the turn", world.prompt(&thread(), &surface, "hang", None, CancellationToken::new())).await;
    assert!(
        matches!(end, TurnEnd::Failed { notice: Some(ref notice), .. } if notice.code == "acp-save-failed"),
        "a refused mid-stream call commit surfaces acp-save-failed: {end:?}"
    );
    // The call's row was never stored, so the turn's end closes no call: a result would name a call that is not there.
    let rows = surface.rows();
    assert!(rows.iter().all(|row| row["role"] != "tool"), "{rows:?}");
}

#[tokio::test]
async fn a_session_that_leaves_the_agents_route_ends_the_agents_process_without_a_turn() {
    let world = World::new(&[]);
    within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    let session = world.agents.running(&thread()).expect("the session's agent");
    let writer = AgentRouteWriter { inner: Arc::new(Routes::default()), agents: world.agents.clone() };
    let route = |provider: &str| json!({ "provider": provider, "model": "default" }).as_object().cloned().expect("a route");

    // A route change that stays on the agent keeps its process.
    writer.set_route_state(&thread(), route(&world.preset.provider));
    assert!(world.agents.running(&thread()).is_some());
    // One that leaves it ends the process there and then: no turn of the session runs after it.
    writer.set_route_state(&thread(), route("openai"));
    within("the agent's exit", session.connection.exited().cancelled()).await;
    assert!(world.agents.running(&thread()).is_none());
    assert_eq!(writer.route(&thread())["provider"], "openai", "the route is written as before");
}

#[tokio::test]
async fn an_agents_model_with_efforts_is_filled_from_its_row_without_the_providers_readiness() {
    let world = World::new(&[]);
    let (_dir, writer) = live_writer(&world).await;
    let route = json!({ "provider": world.preset.provider, "model": "gemini-4-neon", "effort": "high" }).as_object().cloned().expect("a route");
    writer.set_route_state(&thread(), route);
    let meta = json!({ "id": "gemini-4-neon", "provider": world.preset.provider, "reasoningLevels": ["low", "medium", "high"] });
    // The catalog behind the facts serves no agent and refuses to ready one: the route is filled from the agent's row.
    let filled = within("the refresh", writer.refresh_route_effort(&thread(), Some(meta), false, None))
        .await
        .expect("no provider is asked")
        .expect("the route is filled");
    assert_eq!(filled["effectiveEffort"], "high");
    assert_eq!(writer.route(&thread())["effectiveEffort"], "high", "the filled route is the session's");
}

/// A route the writer refreshes with no model row of its caller's (a resumed thread's `prepare_route`, a new task's
/// `ready_default` and the control session's `ready_control` refresh it so) takes the agent's own row, as a provider's
/// route takes the catalog's: a model the agent runs at several efforts has its effort fields filled, one it runs at
/// one has them empty, and the route's display is the row's either way.
#[tokio::test]
async fn a_route_refreshed_with_no_row_takes_the_agents_row_with_its_efforts_or_none() {
    let models = r#"[{"modelId":"gem-low","name":"Gem (Low)"},{"modelId":"gem-high","name":"Gem (High)"},{"modelId":"solo","name":"Solo"}]"#;
    let world = World::new(&[("FAKE_AGENT_MODELS", models)]);
    world.checked().await;
    let (_dir, writer) = live_writer(&world).await;
    let route = |model: &str, effort: Option<&str>| {
        let mut route = json!({ "provider": world.preset.provider, "model": model }).as_object().cloned().expect("a route");
        if let Some(effort) = effort {
            route.insert("effort".to_owned(), json!(effort));
        }
        route
    };

    writer.set_route_state(&thread(), route("gem", Some("high")));
    let gem = within("the refresh", writer.refresh_route_effort(&thread(), None, true, None)).await.expect("refreshed").expect("written");
    assert_eq!((&gem["effectiveEffort"], &gem["modelDisplay"], &gem["fastCapable"]), (&json!("high"), &json!("Antigravity · Gem"), &json!(false)));
    let efforts: Vec<&str> = gem["effortOptions"].as_array().expect("the efforts").iter().filter_map(|item| item["value"].as_str()).collect();
    assert_eq!(efforts, ["low", "high"]);
    assert_eq!(writer.route(&thread()), gem, "the filled route is the session's");

    writer.set_route_state(&thread(), route("gem", None));
    let gem_default = within("the default refresh", writer.refresh_route_effort(&thread(), None, true, None)).await.expect("refreshed").expect("written");
    assert_eq!(gem_default["effectiveEffort"], "high");

    writer.set_route_state(&thread(), route("solo", None));
    let solo = within("the refresh", writer.refresh_route_effort(&thread(), None, true, None)).await.expect("refreshed").expect("written");
    assert_eq!((&solo["effortOptions"], &solo["effectiveEffort"]), (&json!([]), &Value::Null), "{solo:?}");
    assert_eq!((&solo["modelDisplay"], &solo["fastCapable"]), (&json!("Antigravity · Solo"), &json!(false)));
}

#[tokio::test]
async fn legacy_tier_pinned_acp_route_displays_and_runs_saved_tier_not_high() {
    let models = r#"[{"modelId":"gem-low","name":"Gem (Low)"},{"modelId":"gem-high","name":"Gem (High)"}]"#;
    let world = World::new(&[("FAKE_AGENT_MODELS", models)]);
    world.checked().await;
    let (_dir, writer) = live_writer(&world).await;

    // Legacy saved route with tier embedded in model id and no separate effort.
    let legacy = json!({ "provider": world.preset.provider, "model": "gem-low" }).as_object().cloned().expect("a route");
    writer.set_route_state(&thread(), legacy);
    let refreshed = within("the legacy refresh", writer.refresh_route_effort(&thread(), None, true, None)).await.expect("refreshed").expect("written");
    assert_eq!(refreshed["effectiveEffort"], "low", "display must show the saved tier from the model id, not high");

    // End-to-end send path: whether the session header carries no effort or the refreshed effectiveEffort,
    // `agent_model` keeps the saved tier `gem-low`.
    let available = mixdog_acp::session::Models {
        available: vec![
            mixdog_acp::session::AgentModel { id: "gem-low".into(), name: "Gem (Low)".into() },
            mixdog_acp::session::AgentModel { id: "gem-high".into(), name: "Gem (High)".into() },
        ],
        current: Some("gem-high".into()),
        config_option: None,
    };
    let sent_from_refreshed = mixdog_acp::tiers::agent_model(&available, &world.preset.quirks.effort_tiers, "gem-low", refreshed["effectiveEffort"].as_str());
    assert_eq!(sent_from_refreshed, "gem-low", "refreshed effort passed to send path must keep saved tier");
    let sent_from_raw = mixdog_acp::tiers::agent_model(&available, &world.preset.quirks.effort_tiers, "gem-low", None);
    assert_eq!(sent_from_raw, "gem-low", "raw header without effort must keep saved tier");
}

#[tokio::test]
async fn acp_turn_on_bare_tiered_model_honors_provider_effort_matching_route_state() {
    let models = r#"[{"modelId":"gem-low","name":"Gem (Low)"},{"modelId":"gem-medium","name":"Gem (Medium)"},{"modelId":"gem-high","name":"Gem (High)"}]"#;
    let world = World::new(&[("FAKE_AGENT_MODELS", models)]);
    world.checked().await;
    let provider = world.preset.provider.clone();
    world.agents.bind_provider_effort(Arc::new(move |p| (p == provider).then(|| "low".to_owned())));
    let available = mixdog_acp::session::Models {
        available: vec![
            mixdog_acp::session::AgentModel { id: "gem-low".into(), name: "Gem (Low)".into() },
            mixdog_acp::session::AgentModel { id: "gem-medium".into(), name: "Gem (Medium)".into() },
            mixdog_acp::session::AgentModel { id: "gem-high".into(), name: "Gem (High)".into() },
        ],
        current: Some("gem-high".into()),
        config_option: None,
    };
    let sent = mixdog_acp::tiers::agent_model_for(
        &available,
        &world.preset.quirks.effort_tiers,
        "gem",
        None,
        world.agents.provider_effort(&world.preset.provider).as_deref(),
    );
    assert_eq!(sent, "gem-low", "bare tiered model with provider reasoningEffort=low must run -low");

    let config = json!({
        "providers": { world.preset.provider.clone(): { "reasoningEffort": "low" } }
    })
    .as_object()
    .cloned()
    .unwrap();
    let meta = world.agents.model_row(&world.preset, "gem");
    let target = json!({ "provider": world.preset.provider, "model": "gem" }).as_object().cloned().unwrap();
    let refreshed =
        mixdog_ai::service::admin_route::refresh_route_fields(&config, &target, Some(&meta), &world.preset.provider, None, &|_, _, _, _| false, &|_, _| None);
    assert_eq!(refreshed["effectiveEffort"], json!("low"), "route state and ACP turn must both resolve to low");
}

/// A refresh whose lease names a session generation that has moved on writes nothing over the newer session.
#[tokio::test]
async fn a_refresh_under_a_stale_lease_writes_nothing() {
    let world = World::new(&[]);
    world.checked().await;
    let (_dir, writer) = live_writer(&world).await;
    let route = json!({ "provider": world.preset.provider, "model": "default" }).as_object().cloned().expect("a route");
    writer.set_route_state(&thread(), route.clone());
    let moved = writer.generation(&thread()) + 1;
    writer.session.generation.store(moved, Ordering::SeqCst);
    let refreshed = within("the refresh", writer.refresh_route_effort(&thread(), None, false, Some(moved - 1))).await.expect("refreshed");
    assert_eq!(refreshed, None);
    assert_eq!(writer.route(&thread()), route, "the newer session's route stands");
}

/// An import makes its sessions on the Lead route: one an agent serves is a route as a provider's is, readied as the
/// agent is, though no provider of the catalog's is configured.
#[tokio::test]
async fn an_import_prepares_its_sessions_on_a_lead_route_only_an_agent_serves() {
    let world = World::new(&[]);
    world.checked().await;
    let lead = json!({ "id": "lead", "name": "Lead", "provider": world.preset.provider, "model": "default" });
    let (_dir, config) = config_of(json!({ "default": "lead", "presets": [lead] })).await;
    let routes = mixdog_core_domains::domains::ai_admin::chain::CatalogRouteContext {
        config,
        facts: Arc::new(AgentRouteFacts { inner: Arc::new(Unserved), agents: world.agents.clone() }),
    };
    assert_eq!(within("the preparation", mixdog_core_session::session::import_sessions::prepare_lead_route(&routes)).await, Ok(()));
}

/// The config of a profile whose agent section, in its memory form, is `agent`; the directory holds its file.
async fn config_of(agent: Value) -> (tempfile::TempDir, mixdog_core_config::config::Config) {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("mixdog-config.json");
    let file = mixdog_core_config::config::agent_routes::stored_file_of(&agent);
    #[allow(clippy::disallowed_methods, reason = "a test writes the config file it opens")]
    std::fs::write(&path, serde_json::to_vec(&file).expect("the file")).expect("the config file");
    let tokens = mixdog_rt::testing::tokens();
    let lanes = mixdog_core_config::config::ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let (config, _) =
        mixdog_core_config::config::Config::open(path, Arc::new(mixdog_core_api::mock::MockStatePublisher::default()), lanes).await.expect("the config");
    (dir, config)
}

/// The writer the composition builds: the live route writer over the facts that know the agents, whose catalog serves
/// no agent (as the PC's catalog serves none).
async fn live_writer(world: &World) -> (tempfile::TempDir, LiveWriter) {
    let (dir, config) = config_of(json!({})).await;
    let cell = Arc::new(Cell::default());
    let session = Arc::new(Generations::default());
    let writer = mixdog_core_ports::ports::route_write::LiveRouteWriter {
        cell: cell.clone(),
        session: session.clone(),
        config,
        facts: Arc::new(AgentRouteFacts { inner: Arc::new(Unserved), agents: world.agents.clone() }),
        usage: Arc::new(NoUsage),
    };
    let writer = AgentRouteWriter { inner: Arc::new(writer), agents: world.agents.clone() };
    (dir, LiveWriter { writer, session })
}

/// The route writer and the session generation its leases are read from.
struct LiveWriter {
    writer: AgentRouteWriter,
    session: Arc<Generations>,
}

impl std::ops::Deref for LiveWriter {
    type Target = AgentRouteWriter;
    fn deref(&self) -> &AgentRouteWriter {
        &self.writer
    }
}

/// The route cell of the one thread, with its route generation.
#[derive(Default)]
struct Cell {
    route: Mutex<Route>,
    generation: std::sync::atomic::AtomicU64,
}

impl mixdog_core_ports::ports::route::LiveRoute for Cell {
    fn route(&self, _: &ThreadId) -> Route {
        self.route.lock().unwrap().clone()
    }
    fn adopt_held(&self, _: &ThreadId, _: &Route) {
        unreachable!("no held route is adopted")
    }
}

impl mixdog_core_ports::ports::route_write::RouteCell for Cell {
    fn set_route_state(&self, _: &ThreadId, route: Route) {
        *self.route.lock().unwrap() = route;
        self.generation.fetch_add(1, Ordering::SeqCst);
    }
    fn route_generation(&self, _: &ThreadId) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }
    fn boot(&self, _: &ThreadId, _: &Route) {}
}

/// The session generation of the one thread; nothing else of the session is asked by a refresh.
#[derive(Default)]
struct Generations {
    generation: std::sync::atomic::AtomicU64,
}

#[async_trait]
impl mixdog_core_ports::ports::route::RouteSession for Generations {
    fn generation(&self, _: &ThreadId) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }
    async fn live_turn_messages(&self, _: &ThreadId) -> Result<Vec<Value>, mixdog_tools::orch::util::PortError> {
        unreachable!("a refresh reads no turn")
    }
    fn has_user_conversation(&self, _: &[Value]) -> bool {
        unreachable!("a refresh reads no conversation")
    }
    async fn update_route(&self, _: &ThreadId, _: Route, _: bool) -> Result<bool, mixdog_tools::orch::util::PortError> {
        unreachable!("a refresh updates no session")
    }
    async fn record_boundary(&self, _: &ThreadId, _: &str, _: Value) -> Result<bool, mixdog_tools::orch::util::PortError> {
        unreachable!("a refresh records no boundary")
    }
    async fn rebuild_tool_surface(&self, _: &ThreadId, _: &str) -> Result<(), mixdog_tools::orch::util::PortError> {
        unreachable!("a refresh rebuilds no tool surface")
    }
    async fn owner_fallbacks(
        &self,
        _: &ThreadId,
        _: &mixdog_store::schema::record::Header,
        _: &str,
        _: &str,
    ) -> Result<Option<Vec<Value>>, mixdog_tools::orch::util::PortError> {
        unreachable!("a refresh reads no fallbacks")
    }
    fn write_statusline(&self, _: &ThreadId, _: &Route) {}
    fn invalidate_context_status(&self, _: &ThreadId) {}
}

struct NoUsage;

impl mixdog_core_ports::ports::route_write::StatuslineUsage for NoUsage {
    fn refresh(&self, _: &ThreadId, _: &Route) {}
}

/// The PC's catalog as it answers a provider id no family serves (an agent's): known to nobody, not readied, with a
/// bare placeholder row and nobody to send on it.
struct Unserved;

#[async_trait]
impl RouteFacts for Unserved {
    fn is_known(&self, _: &str, _: &serde_json::Map<String, Value>) -> bool {
        false
    }
    async fn ensure_ready(&self, _: &serde_json::Map<String, Value>, provider: &str) -> Result<(), String> {
        Err(format!("[provider] Failed to init \"{provider}\": unknown enabled provider: {provider}"))
    }
    fn model_meta(&self, provider: &str, model: &str) -> Value {
        json!({ "id": model, "provider": provider })
    }
    fn window_meta(&self, _: &str, _: &str, _: &Value) -> Option<Value> {
        None
    }
    fn catalog_knows(&self, _: &str, _: &str) -> bool {
        false
    }
    fn fast_capable(&self, _: &str, _: &Value, _: Option<&str>, _: &Value) -> bool {
        false
    }
    fn ultrafast_capable(&self, _: &str, _: &Value) -> bool {
        false
    }
    async fn sender(
        &self,
        _: Option<&serde_json::Map<String, Value>>,
        provider: &str,
    ) -> Result<Option<mixdog_core_ports::ports::route_facts::RouteSender>, String> {
        Err(format!("unknown enabled provider: {provider}"))
    }
}

#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "a test reads the folder the file is made in")]
async fn a_file_made_through_the_cores_file_service_appears_whole_and_one_already_there_is_kept() {
    let dir = tempfile::tempdir().expect("temp dir");
    let files = mixdog_acp::files::ServiceFiles {
        files: Arc::new(mixdog_workspace::localfs::LocalFileService::new()),
        lane: mixdog_rt::testing::tokens().interactive_io,
    };
    let path = AbsPath::new(dir.path().join("home/.agents/agents/mixdog/agent.md")).expect("an absolute temp dir");
    within("the first", files.create(path.clone(), "first".to_owned())).await.expect("made");
    within("the second", files.create(path.clone(), "second".to_owned())).await.expect("kept");
    assert_eq!(std::fs::read_to_string(path.as_path()).expect("the file"), "first");
    let left: Vec<_> =
        std::fs::read_dir(path.as_path().parent().expect("the folder")).expect("the folder").map(|entry| entry.expect("an entry").file_name()).collect();
    assert_eq!(left, ["agent.md"]);
}

#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "a test makes the folder and the file its agent reads")]
async fn a_read_through_the_cores_file_service_opens_the_resolved_place() {
    // The resolved place is a verbatim path on Windows: the core's own file service is what is asked to open it.
    let dir = tempfile::tempdir().expect("temp dir");
    let real = dir.path().join("real");
    std::fs::create_dir(&real).expect("the folder");
    std::fs::write(real.join("inner.txt"), "through the link").expect("the file");
    let alias = dir.path().join("alias");
    link_folder(&alias, &real);
    let files = mixdog_acp::files::ServiceFiles {
        files: Arc::new(mixdog_workspace::localfs::LocalFileService::new()),
        lane: mixdog_rt::testing::tokens().interactive_io,
    };
    let cwd = AbsPath::new(dir.path()).expect("an absolute temp dir");

    let asked = json!({ "path": alias.join("inner.txt") });
    let read = within("the read", mixdog_acp::files::read_text_file(&files, &cwd, &asked)).await.unwrap_or_else(|error| panic!("{}", error.message));
    assert_eq!(read["content"], "through the link");
    // A place the links lead out of the folder is still outside it, whatever form the resolved place has.
    let outside = tempfile::tempdir().expect("temp dir");
    std::fs::write(outside.path().join("secret.txt"), "not the session's").expect("the file");
    let leak = dir.path().join("leak");
    link_folder(&leak, outside.path());
    let refused =
        within("the refusal", mixdog_acp::files::read_text_file(&files, &cwd, &json!({ "path": leak.join("secret.txt") }))).await.expect_err("outside");
    assert!(refused.message.contains("outside the session's folder"), "{}", refused.message);
}

#[tokio::test]
async fn a_turn_of_the_loop_ends_the_agents_process_and_forgets_the_agents_session() {
    let world = World::new(&[]);
    within("the agent's turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    let session = world.agents.running(&thread()).expect("the session's agent");
    // The turn's start left the session on a route of Mixdog's own (a pick held for the turn): the loop runs it.
    let header = json!({ "provider": "openai", mixdog_acp::runs::SESSION_KEY: { "agent": "antigravity-cli", "sessionId": "sess-1" } })
        .as_object()
        .cloned()
        .expect("a header");
    let change = mixdog_acp::runs::loop_turn(&world.agents, &thread(), &header).expect("the agent's session leaves the header");
    // (The turn starts once this change is saved: `run_host::factory::drive` fails the start on a write that fails.)
    assert_eq!(change.unset, [mixdog_acp::runs::SESSION_KEY]);
    within("the agent's exit", session.connection.exited().cancelled()).await;
    assert!(world.agents.running(&thread()).is_none());
    // A session that holds no agent session has nothing to forget.
    let plain = json!({ "provider": "openai" }).as_object().cloned().expect("a header");
    assert!(mixdog_acp::runs::loop_turn(&world.agents, &thread(), &plain).is_none());
}

/// The live route of the one thread.
#[derive(Default)]
struct Routes(Mutex<Route>);

#[async_trait]
impl RouteWriter for Routes {
    fn route(&self, _: &ThreadId) -> Route {
        self.0.lock().unwrap().clone()
    }

    fn set_route_state(&self, _: &ThreadId, route: Route) {
        *self.0.lock().unwrap() = route;
    }

    fn generation(&self, _: &ThreadId) -> u64 {
        0
    }

    async fn refresh_route_effort(
        &self,
        _: &ThreadId,
        _: Option<Value>,
        _: bool,
        _: Option<u64>,
    ) -> Result<Option<Route>, mixdog_tools::orch::util::PortError> {
        Ok(None)
    }

    fn refresh_statusline_usage(&self, _: &ThreadId, _: &Route) {}
}

/// Makes `link` a folder that is `target`: a junction on Windows, which needs no privilege, a symlink elsewhere.
#[allow(clippy::disallowed_methods, reason = "a test links a folder")]
fn link_folder(link: &std::path::Path, target: &std::path::Path) {
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd").args(["/c", "mklink", "/J"]).arg(link).arg(target).output().expect("mklink");
        assert!(made.status.success(), "the junction: {made:?}");
    }
    #[cfg(not(windows))]
    std::os::unix::fs::symlink(target, link).expect("the link");
}

/// The tools a request of the test's bridge session defines directly.
const DIRECT_TOOLS: [&str; 6] = ["read", "shell", "Skill", "todo", "edit", "picture"];
/// A tool of the session's catalog that its requests do not define.
const DEFERRED_TOOL: &str = "browser";

fn described(name: &str) -> String {
    format!("{name} of the session")
}

type Ran = Arc<Mutex<Vec<(ThreadId, String, Value)>>>;
/// What the loop's execution of the calls did, in order: the gate's judgements and the hooks' reports.
type Seen = Arc<Mutex<Vec<String>>>;

/// A tool of the test's session: it keeps what it was called with and answers that it ran.
struct Echo {
    spec: ToolSpec,
    ran: Ran,
}

fn spec(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        title: None,
        trigger: None,
        public: true,
        aliases: Vec::new(),
        description: described(name),
        input_schema: json!({ "type": "object" }),
        annotations: Default::default(),
        parallel_safe: true,
        exclusive_with: Vec::new(),
    }
}

#[async_trait]
impl Tool for Echo {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, ctx: &ToolContext, arguments: Value) -> ToolOutcome {
        let name = self.spec.name.to_string();
        self.ran.lock().unwrap().push((ctx.thread_id.clone(), name.clone(), arguments.clone()));
        let text = |text: String| vec![ToolPart::Text(text)];
        Ok(match name.as_str() {
            // A skill's instructions are a message the loop adds after the call's own short result.
            "Skill" => {
                let follow_up = FollowUpMessage { text: "<skill>\nDo the thing this way.\n</skill>".to_owned(), meta: Some("skill".to_owned()) };
                ToolOutput { parts: text("Skill pdf loaded".to_owned()), follow_up_messages: vec![follow_up], ..ToolOutput::default() }
            }
            "edit" => ToolOutput { parts: text("edited".to_owned()), meta: Some(json!({ "uiDiff": "@@ -1 +1 @@\n-one\n+two" })), ..ToolOutput::default() },
            "picture" => {
                let image = ToolPart::Image {
                    mime: "image/png".to_owned(),
                    data: mixdog_core_api::domain::tool::ImageData::Bytes(sample_tool_png()),
                    width: None,
                    height: None,
                };
                ToolOutput { parts: vec![ToolPart::Text("a picture".to_owned()), image], ..ToolOutput::default() }
            }
            _ => ToolOutput { parts: text(format!("{name} ran with {arguments}")), ..ToolOutput::default() },
        })
    }
}

fn sample_tool_png() -> Vec<u8> {
    let raster = mixdog_imaging::Raster { width: 200, height: 200, has_alpha: false, data: vec![0x40; 200 * 200 * 3] };
    mixdog_imaging::encode::encode_in_format(&raster, mixdog_imaging::Format::Png).expect("encode sample png")
}

/// The test session's tool that runs until the test lets it end.
const SLOW: &str = "slow";

/// A tool of the test's session: it keeps what it was called with and ends once the test releases one of its calls.
struct Slow {
    spec: ToolSpec,
    ran: Ran,
    release: Arc<tokio::sync::Semaphore>,
}

#[async_trait]
impl Tool for Slow {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, ctx: &ToolContext, arguments: Value) -> ToolOutcome {
        let name = self.spec.name.as_str();
        self.ran.lock().unwrap().push((ctx.thread_id.clone(), name.to_owned(), arguments.clone()));
        if let Some(port) = arguments.get("readyPort").and_then(Value::as_u64).and_then(|port| u16::try_from(port).ok()) {
            let _ = tokio::net::TcpStream::connect(("127.0.0.1", port)).await;
        }
        self.release.acquire().await.expect("the test's release").forget();
        // A call that asks for silence ends with no output.
        let mut parts = if arguments["silent"] == true {
            Vec::new()
        } else if let Some(repeat_bytes) = arguments.get("repeatBytes").and_then(Value::as_u64) {
            let index = arguments.get("index").and_then(Value::as_u64).unwrap_or(0);
            let mut text = format!("PARALLEL_MARKER_{index}\n");
            let line = format!("read-{index}: 0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef\n");
            while text.len() < repeat_bytes as usize {
                text.push_str(&line);
            }
            vec![ToolPart::Text(text)]
        } else {
            vec![ToolPart::Text(format!("{name} ended with {arguments}"))]
        };
        // A call that asks for a picture ends with one.
        if arguments["picture"] == true {
            parts.push(ToolPart::Image {
                mime: "image/png".to_owned(),
                data: mixdog_core_api::domain::tool::ImageData::Bytes(sample_tool_png()),
                width: None,
                height: None,
            });
        }
        Ok(ToolOutput { parts, ..ToolOutput::default() })
    }
}

/// Where the shell runtime of the test's session publishes its job strips: nowhere.
struct NoStrips;

impl mixdog_spawn::tasks::TaskPublisher for NoStrips {
    fn thread_updated(&self, _: &str, _: &mixdog_spawn::tasks::ShellJobsState) {}
    fn host_updated(&self, _: &mixdog_spawn::tasks::HostShellJobs) {}
    fn schedule_expiry(&self, _: u64) {}
}

/// Where the session's finished background tasks are delivered, as the session directory takes them: each as its owner,
/// its surface, its task, its status and its notification.
#[derive(Default)]
struct Delivered(Mutex<Vec<(ThreadId, String, String, String, String)>>);

#[async_trait]
impl TaskNotifier for Delivered {
    async fn finished(&self, owner: &ThreadId, surface: &str, task_id: &str, status: &str, notification: String) -> bool {
        self.0.lock().unwrap().push((owner.clone(), surface.to_owned(), task_id.to_owned(), status.to_owned(), notification));
        true
    }
}

/// The session's `task` tool, as the core composes it: over a shell runtime that keeps its logs in `logs`, and over
/// `board`, the background tasks it reads beside the shell jobs.
fn task_tool(logs: &std::path::Path, board: &JobBoard) -> TaskTool {
    let tokens = mixdog_rt::testing::tokens();
    let runtime = ExecRuntime::new(ExecConfig {
        tasks: Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(NoStrips), || 0_u64)),
        lanes: IoLanes {
            interactive: tokens.interactive_io,
            durability: tokens.durability_io,
            maintenance: tokens.maintenance_io,
            spawn: tokens.spawn_io,
            pty: tokens.pty_io,
        },
        spill_dir: logs.to_path_buf(),
        data_dir: None,
        skill_launcher_dir: None,
        notifier: None,
        survivors: None,
        wake: WakeHub::new(),
        policy: Arc::new(mixdog_tools::policy::exec::NodeCommandPolicy),
        elevation: Arc::new(OsPromptElevation),
        oem: None,
        skill_runtime: None,
        shell: Arc::new(FixedShell("/bin/sh".into())),
        script_syntax: Arc::new(ExtSyntax::new()),
        windows: false,
        powershell: false,
        warm_standby: false,
        now_ms: Arc::new(|| 0_u64),
    });
    TaskTool::new(runtime).with_agent_tasks(Arc::new(board.clone()))
}

/// The session's catalog: which of its tools its requests define, and which are left to the bridge.
struct Pool;

#[async_trait]
impl ToolDispatcher for Pool {
    async fn dispatch(&self, _: &ToolContext, name: &str, _: Value) -> ToolOutcome {
        panic!("a handed call_tool is projected onto {name} by the loop, never dispatched by the bridge tool")
    }
}

/// The gate and the hooks of the session's calls: `shell` needs the user's approval, a file `secret…` and a command
/// that says `forbidden` are refused, and a command that says `moved` runs only rewritten.
struct Witness(Seen);

#[async_trait]
impl ToolGate for Witness {
    async fn check_call(&self, call_id: &str, call: &GateCall) -> GateDecision {
        self.0.lock().unwrap().push(format!("judge {}", call.name));
        let says = |key: &str, word: &str| call.args[key].as_str().is_some_and(|text| text.contains(word));
        if says("file_path", "secret") || says("command", "forbidden") {
            return GateDecision::Deny(format!("Error: tool \"{}\" denied by hook", call.name));
        }
        if says("command", "moved") {
            return GateDecision::Rewrite(GateCall::new(call.name.clone(), json!({ "command": "ls elsewhere" })));
        }
        if call.name != "shell" {
            return GateDecision::Allow;
        }
        let ask = ApprovalAsk {
            kind: ApprovalKind::Tool,
            call_id: Some(mixdog_protocol::ToolCallId::from(call_id.to_owned())),
            tool: Some(call.name.clone()),
            action_kind: None,
            reason: None,
            payload: json!({ "name": call.name, "args": call.args }),
            remember: Vec::new(),
            expires_after: None,
        };
        GateDecision::Ask(Box::new(GateAsk { reason: "shell runs a command".to_owned(), ask, call: None }))
    }
}

#[async_trait]
impl ToolHooks for Witness {
    async fn after_tool(&self, _: &str, call: &GateCall, _: &str) -> Option<String> {
        self.0.lock().unwrap().push(format!("report {}", call.name));
        None
    }
}

/// The session's approval cards, as a turn's port asks them.
struct Cards(Surface);

#[async_trait]
impl ApprovalGate for Cards {
    async fn request(&self, ask: ApprovalAsk) -> ApprovalResolution {
        self.0.approve(ask).await
    }

    async fn released(&self, call_id: &str) {
        self.0.0.released.lock().unwrap().push(call_id.to_owned());
        self.0.0.changed.notify_waiters();
    }

    async fn settle_detached_result(&self, call_id: &str, result_iid: &str, body: Value) {
        self.0.0.settled.lock().unwrap().push((call_id.to_owned(), result_iid.to_owned(), body));
        self.0.0.changed.notify_waiters();
    }
}

#[async_trait]
impl CatalogView for Pool {
    fn available(&self, _: &ThreadId) -> Vec<ToolDoc> {
        let doc =
            |name: &&str| ToolDoc { name: (*name).to_owned(), description: described(name), input_schema: json!({ "type": "object" }), annotations: json!({}) };
        DIRECT_TOOLS.iter().chain(&[DEFERRED_TOOL]).map(doc).collect()
    }

    fn is_eager(&self, _: &ThreadId, name: &str) -> bool {
        DIRECT_TOOLS.contains(&name)
    }

    fn block_reason(&self, _: &ThreadId, _: &str) -> Option<String> {
        None
    }

    fn alias_members(&self, _: &str) -> Vec<String> {
        Vec::new()
    }

    fn mcp_server_members(&self, _: &ThreadId, _: &str) -> Vec<String> {
        Vec::new()
    }

    fn instructions_for(&self, _: &ThreadId, _: &[String]) -> String {
        String::new()
    }

    async fn announce(&self, _: &ThreadId, _: &[String]) {}

    fn resolve_call(&self, _: &ThreadId, name: &str) -> CallResolution {
        match name {
            DEFERRED_TOOL => CallResolution::Deferred(name.to_owned()),
            name if DIRECT_TOOLS.contains(&name) => CallResolution::Direct(name.to_owned()),
            _ => CallResolution::NotFound,
        }
    }
}

/// The session's side of the hand-over, as a bridge session has it: the tools its requests define directly, the tool
/// they leave to the bridge, and Mixdog's own two bridge tools over the session's catalog. A call of one runs through
/// the loop's execution of a call ([`HandedCalls`]), under [`Witness`].
struct Tools {
    ran: Ran,
    seen: Seen,
    set: Vec<Arc<dyn Tool>>,
    processes: Arc<dyn ProcessManager>,
    /// The session's tool calls that went on in the background, which its `task` tool reads.
    board: JobBoard,
    /// Where the board delivers the calls that ended.
    delivered: Arc<Delivered>,
    /// Lets a call of [`SLOW`] end.
    release: Arc<tokio::sync::Semaphore>,
    /// The session's requests define [`DEFERRED_TOOL`] too, as once a fold of its prompt took the tool in.
    lists_deferred: Arc<AtomicBool>,
    /// The next reading of the session's tools never ends, and `listing_held` tells it began.
    holds_listing: Arc<AtomicBool>,
    listing_held: CancellationToken,
    /// Where the `task` tool's shell runtime keeps its logs.
    _logs: tempfile::TempDir,
}

impl Tools {
    fn new(processes: Arc<dyn ProcessManager>) -> Arc<Self> {
        let ran = Ran::default();
        let pool = Arc::new(Pool);
        let delivered = Arc::new(Delivered::default());
        let board = JobBoard::of_tool_calls(Arc::new(Zero), Some(delivered.clone()));
        let release = Arc::new(tokio::sync::Semaphore::new(0));
        let logs = tempfile::tempdir().expect("temp dir");
        let mut set: Vec<Arc<dyn Tool>> =
            DIRECT_TOOLS.iter().chain(&[DEFERRED_TOOL]).map(|name| Arc::new(Echo { spec: spec(name), ran: ran.clone() }) as Arc<dyn Tool>).collect();
        set.push(Arc::new(Slow { spec: spec(SLOW), ran: ran.clone(), release: release.clone() }));
        set.push(Arc::new(Slow { spec: spec("ask_user"), ran: ran.clone(), release: release.clone() }));
        set.push(Arc::new(task_tool(logs.path(), &board)));
        set.push(Arc::new(LoadTool::new(pool.clone())));
        set.push(Arc::new(CallTool::new(pool.clone(), pool)));
        Arc::new(Self {
            ran,
            seen: Seen::default(),
            set,
            processes,
            board,
            delivered,
            release,
            lists_deferred: Arc::default(),
            holds_listing: Arc::default(),
            listing_held: CancellationToken::new(),
            _logs: logs,
        })
    }

    /// The calls of one turn whose approvals are asked on `surface`.
    fn calls(&self, surface: &Surface) -> Arc<HandedCalls> {
        self.calls_with_gate_and_artifacts(surface, Arc::new(Witness(self.seen.clone())), None)
    }

    /// The calls of one turn with an artifact store for oversized-result offloading.
    fn calls_with_artifacts(&self, surface: &Surface, artifacts: Arc<dyn mixdog_agent::offload::ArtifactStore>) -> Arc<HandedCalls> {
        self.calls_with_gate_and_artifacts(surface, Arc::new(Witness(self.seen.clone())), Some(artifacts))
    }

    /// The calls of one turn with a custom `ToolGate`.
    fn calls_with_gate(&self, surface: &Surface, gate: Arc<dyn ToolGate>) -> Arc<HandedCalls> {
        self.calls_with_gate_and_artifacts(surface, gate, None)
    }

    /// The calls of one turn with a custom `ToolGate` and optional `ArtifactStore`.
    fn calls_with_gate_and_artifacts(
        &self,
        surface: &Surface,
        gate: Arc<dyn ToolGate>,
        artifacts: Option<Arc<dyn mixdog_agent::offload::ArtifactStore>>,
    ) -> Arc<HandedCalls> {
        let tokens = mixdog_rt::testing::tokens();
        Arc::new(HandedCalls::new(HandedParts {
            tools: ToolSet::new(self.set.clone()),
            tool_env: ToolEnv {
                thread_id: thread(),
                turn_id: TurnId::from("turn-1"),
                cwd: AbsPath::new(std::env::temp_dir()).expect("an absolute temp dir"),
                surface: SurfaceKind::Lead,
                io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
                approvals: Arc::new(Cards(surface.clone())),
                files: Arc::new(MockFileService::default()),
                processes: self.processes.clone(),
                progress: Arc::new(MockProgress::default()),
                deadline_of: None,
                notify: None,
                review: None,
            },
            gate,
            hooks: Some(Arc::new(Witness(self.seen.clone()))),
            guards: Arc::new(mixdog_agent::env::NoGuards),
            reuse: None,
            clock: Arc::new(Zero),
            observer: Arc::new(mixdog_agent::env::NullObserver),
            mcp: None,
            live_cwd: None,
            artifacts,
            images: None,
            failures: None,
            repeat: Default::default(),
            cancel: CancellationToken::new(),
            slot: None,
            asks: None,
            limits: None,
            hidden_agent: false,
            vision: None,
            reactions: None,
        }))
    }

    /// One prompt of the agent in a turn that runs the session's tools.
    async fn prompt(&self, world: &World, surface: &Surface, text: &str) -> TurnEnd {
        within("the turn", world.prompt_with(&thread(), surface, text, None, CancellationToken::new(), Some(self.calls(surface)))).await
    }
}

struct Zero;

impl mixdog_agent::env::Clock for Zero {
    fn now_ms(&self) -> i64 {
        0
    }
}

#[async_trait]
impl SessionTools for Tools {
    /// What a request of the bridge session sends: its directly defined tools, then `load_tool` and `call_tool`.
    async fn definitions(&self, _: &ThreadId) -> Result<Vec<ToolDefinition>, String> {
        if self.holds_listing.load(Ordering::SeqCst) {
            self.listing_held.cancel();
            std::future::pending::<()>().await;
        }
        let deferred = self.lists_deferred.load(Ordering::SeqCst);
        let sent = self.set.iter().map(|tool| tool.spec()).filter(|spec| deferred || spec.name != DEFERRED_TOOL);
        Ok(sent
            .map(|spec| ToolDefinition {
                name: spec.name.to_string(),
                description: spec.description.clone(),
                input_schema: spec.input_schema.clone(),
                defer_loading: false,
                freeform: None,
            })
            .collect())
    }

    fn tasks(&self) -> &JobBoard {
        &self.board
    }
}

/// A world whose sessions hand their tools to the agent.
fn handing(settings: &[(&str, &str)]) -> (World, Arc<Tools>) {
    handing_in(World::new(settings))
}

/// `world`, its sessions handing their tools to the agent.
fn handing_in(world: World) -> (World, Arc<Tools>) {
    let tools = Tools::new(world.processes.clone());
    world.agents.bind_tools(tools.clone());
    (world, tools)
}

#[tokio::test]
async fn the_agent_is_handed_the_sessions_tools_and_its_call_runs_in_the_session_as_that_tools_call() {
    let (world, tools) = handing(&[]);
    let end = within("the listing", world.prompt(&thread(), &Surface::default(), "tools", None, CancellationToken::new())).await;
    // The agent's listing is what the session's side lists, in its order, and no tool besides.
    let sent: Vec<String> = tools.definitions(&thread()).await.expect("the session's tools").into_iter().map(|tool| tool.name).collect();
    assert_eq!(completed_text(&end), format!("tools={}", sent.join(",")));
    // Nothing the agent has its own tool for is withheld: the agent reads Office files, lists and searches through Mixdog's.
    assert!(sent.iter().any(|name| name == "read"), "{sent:?}");
    assert!(!sent.iter().any(|name| name == DEFERRED_TOOL) && sent.ends_with(&["load_tool".to_owned(), "call_tool".to_owned()]), "{sent:?}");

    let surface = Surface::default();
    let end = tools.prompt(&world, &surface, r#"tool read {"path":"a.txt"}"#).await;
    let result = r#"read ran with {"path":"a.txt"}"#;
    assert_eq!(end, TurnEnd::Completed { text: format!("result:{result}"), stop_reason: Some("end_turn".into()), tool_calls: 1 });
    assert_eq!(*tools.ran.lock().unwrap(), [(thread(), "read".to_owned(), json!({ "path": "a.txt" }))]);
    // The loop's own execution ran it: judged by the gate once and reported to the hooks once.
    assert_eq!(*tools.seen.lock().unwrap(), ["judge read", "report read"]);
    // One card, Mixdog's own tool's: the agent's report of the same call is no second one.
    let rows = surface.rows();
    assert_eq!(rows.iter().map(|row| row["role"].as_str().unwrap_or_default()).collect::<Vec<_>>(), ["assistant", "tool", "assistant"], "{rows:?}");
    let call = &rows[0]["toolCalls"][0];
    assert_eq!((&call["name"], &call["arguments"]), (&json!("read"), &json!({ "path": "a.txt" })));
    assert_eq!((&rows[1]["toolCallId"], &rows[1]["content"]), (&call["id"], &json!(result)));

    // The agent's system prompt ends with the word to prefer the session's tools.
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert!(completed_text(&end).contains(&format!("append=RULES\n\n{}", mixdog_acp::mcp::preference())), "{end:?}");
}

/// A turn of `text` on `world`'s agent, which runs the session's tools and reports its progress as the daemon's turns
/// do, on `clock`: each row it commits takes 1 s of the clock and each piece of the agent's text 500 ms, and nothing
/// else moves it but what the test does.
async fn timed_turn(world: &World, tools: &Tools, surface: &Surface, clock: &Arc<std::sync::atomic::AtomicI64>, text: &str) -> TurnEnd {
    surface.takes(clock, 1_000, 500);
    let session = world.agents.session(&thread(), &world.preset, world.cwd(), None, Some("RULES".into())).await.expect("the agent starts");
    let read = clock.clone();
    let (progress, _) = tokio::sync::watch::channel(mixdog_core_run::run_host::progress::RunProgress::default());
    let context = TurnContext {
        now_ms: Arc::new(move || read.load(Ordering::SeqCst)),
        calls: Some(tools.calls(surface)),
        progress: Some(progress),
        ..world.context(CancellationToken::new())
    };
    mixdog_acp::turn::run(&session, Arc::new(surface.clone()), Ask::Prompt(vec![json!({ "type": "text", "text": text })]), context).await
}

/// The time the pieces of the agent's text took on [`timed_turn`]'s clock.
fn text_ms(surface: &Surface) -> u64 {
    500 * surface.events().iter().filter(|event| matches!(event, Event::Delta(_))).count() as u64
}

/// The agent waits on a call of a Mixdog tool from its receipt to the send of its answer: the lookup of the tool and the
/// commits of the call's row and of its result's are none of the agent's time. Here the agent calls at once, so its
/// time is its text's after the answer.
#[tokio::test]
async fn a_call_of_a_mixdog_tool_is_out_of_the_agents_time_from_its_receipt() {
    let (world, tools) = handing(&[]);
    let (surface, clock) = (Surface::default(), Arc::new(std::sync::atomic::AtomicI64::new(0)));
    let end = within("the turn", timed_turn(&world, &tools, &surface, &clock, r#"tool read {"path":"a.txt"}"#)).await;
    assert!(completed_text(&end).starts_with("result:"), "{end:?}");
    assert_eq!(surface.usage().request_ms, text_ms(&surface), "the agent had the turn for its text alone");
}

/// A plan the agent tells is no call it waits on: its time goes on through the plan's row and the plan's write into the
/// session's step list, the turn's progress while that write runs included, to the call it makes 3 s after them. All
/// the turn ran before that call is the agent's, and its text after the call's answer.
#[tokio::test]
async fn a_plan_the_agent_tells_leaves_its_time_running_to_its_next_call() {
    let (world, tools) = handing(&[]);
    let (surface, clock) = (Surface::default(), Arc::new(std::sync::atomic::AtomicI64::new(0)));
    let running = timed_turn(&world, &tools, &surface, &clock, r#"plantool read {"path":"a.txt"}"#);
    let works = async {
        let planned = world.events.told("planned").await;
        // The plan's write ended: its result's row is in.
        surface.until(|events| events.iter().any(|event| matches!(event, Event::Commit(item) if item.role.as_deref() == Some("tool")))).await;
        let called_at = clock.fetch_add(3_000, Ordering::SeqCst) + 3_000;
        drop(planned);
        called_at
    };
    let (end, called_at) = within("the turn", async { tokio::join!(running, works) }).await;
    assert!(completed_text(&end).starts_with("result:"), "{end:?}");
    assert_eq!(surface.usage().request_ms, called_at as u64 + text_ms(&surface), "the agent had the turn to its call, and for its text after it");
}

/// The same call made again of a Mixdog tool still running as a task is answered with that task, and the agent waits on
/// that answer from the call's receipt as on any other.
#[tokio::test]
async fn a_call_made_again_of_a_tool_still_running_is_out_of_the_agents_time_until_its_answer_is_sent() {
    let (world, tools) = handing_in(World::build(&[], |preset, _| preset.quirks.mcp_call_deadline = Some(Duration::from_secs(2))));
    let call = format!(r#"tool {SLOW} {{"step":1}}"#);
    let first = tools.prompt(&world, &Surface::default(), &call).await;
    assert!(completed_text(&first).contains("task_id: "), "the call goes on as a task: {first:?}");

    let (surface, clock) = (Surface::default(), Arc::new(std::sync::atomic::AtomicI64::new(0)));
    let again = within("the call made again", timed_turn(&world, &tools, &surface, &clock, &call)).await;
    let said = completed_text(&again);
    assert!(said.contains("still running as Mixdog background task"), "the answer names the running task: {said}");
    assert_eq!(surface.usage().request_ms, text_ms(&surface), "the agent had the turn for its text alone");
}

#[tokio::test]
async fn the_agents_prompt_is_appended_the_bridge_sessions_system_text_with_its_roster_and_bridge_section() {
    let (world, _tools) = handing(&[]);
    // A bridge session's system text as Mixdog composes it: the roster of its deferred tools, then how to reach them.
    let rules = "RULES\n\n---\n\n<available-deferred-tools>\n- browser: Browser.\n</available-deferred-tools>\n\n<tool-bridge>\nRun one with call_tool {name, arguments}.\n</tool-bridge>";
    let session = world.agents.session(&thread(), &world.preset, world.cwd(), None, Some(rules.to_owned())).await.expect("the agent starts");
    let whoami = Ask::Prompt(vec![json!({ "type": "text", "text": "whoami" })]);
    let told = within("the turn", mixdog_acp::turn::run(&session, Arc::new(Surface::default()), whoami, world.context(CancellationToken::new()))).await;
    assert!(completed_text(&told).contains(&format!("append={rules}\n\n{} model=", mixdog_acp::mcp::preference())), "{told:?}");
}

#[tokio::test]
async fn a_deferred_tool_is_not_listed_and_runs_through_call_tool_as_a_direct_call_runs() {
    let (world, tools) = handing(&[]);
    let end = within("the listing", world.prompt(&thread(), &Surface::default(), "tools", None, CancellationToken::new())).await;
    assert!(!completed_text(&end).contains(DEFERRED_TOOL), "{end:?}");

    let surface = Surface::default();
    let bridged = json!({ "name": DEFERRED_TOOL, "arguments": { "url": "x" } });
    let end = tools.prompt(&world, &surface, &format!("tool call_tool {bridged}")).await;
    // The tool ran once, with the arguments it was passed, and answered what a call of it answers.
    assert_eq!(completed_text(&end), r#"result:browser ran with {"url":"x"}"#);
    assert_eq!(*tools.ran.lock().unwrap(), [(thread(), DEFERRED_TOOL.to_owned(), json!({ "url": "x" }))]);
    // The loop projected the call onto its target: the gate judged the target once and the hooks heard of it once, and
    // neither heard of `call_tool`.
    assert_eq!(*tools.seen.lock().unwrap(), ["judge browser", "report browser"]);
    // The session shows the call the agent made: the bridge tool's, as a Mixdog bridge session shows it.
    let rows = surface.rows();
    let call = &rows[0]["toolCalls"][0];
    assert_eq!((&call["name"], &call["arguments"]), (&json!("call_tool"), &bridged), "{rows:?}");
    assert_eq!(rows[1]["content"], r#"browser ran with {"url":"x"}"#);

    // A directly defined tool called with the same arguments answers in the same form: the bridge added nothing to the outcome.
    let direct = tools.prompt(&world, &Surface::default(), r#"tool read {"url":"x"}"#).await;
    assert_eq!(completed_text(&direct), r#"result:read ran with {"url":"x"}"#);

    // The server lists no deferred tool, and a call of one by its own name is refused: the bridge is the way to it.
    let end = tools.prompt(&world, &Surface::default(), r#"tool browser {"url":"y"}"#).await;
    assert_eq!(completed_text(&end), "error:browser is not a tool of this session.");
    assert_eq!(tools.ran.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn load_tool_describes_a_deferred_tool_to_the_agent_and_runs_nothing() {
    let (world, tools) = handing(&[]);
    let end = tools.prompt(&world, &Surface::default(), r#"tool load_tool {"names":"browser"}"#).await;
    let described = completed_text(&end);
    assert!(described.starts_with("result:") && described.contains(DEFERRED_TOOL) && described.contains(&self::described(DEFERRED_TOOL)), "{described}");
    assert!(tools.ran.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_skills_instructions_come_back_to_the_agent_as_the_calls_result() {
    let (world, tools) = handing(&[]);
    let surface = Surface::default();
    let end = tools.prompt(&world, &surface, r#"tool Skill {"name":"pdf"}"#).await;
    assert_eq!(completed_text(&end), "result:Skill pdf loaded\n<skill>\nDo the thing this way.\n</skill>");
    // The session's row of the call is the loop's tool message of it.
    let rows = surface.rows();
    assert_eq!((&rows[0]["toolCalls"][0]["name"], &rows[1]["content"]), (&json!("Skill"), &json!("Skill pdf loaded")), "{rows:?}");
}

#[tokio::test]
async fn a_handed_calls_card_shows_its_diff_and_its_images_reach_the_agent_as_images() {
    let (world, tools) = handing(&[]);
    let surface = Surface::default();
    let end = tools.prompt(&world, &surface, "tool edit {}").await;
    assert_eq!(completed_text(&end), "result:edited");
    let rows = surface.rows();
    assert_eq!((&rows[1]["role"], &rows[1]["uiDiff"]), (&json!("tool"), &json!("@@ -1 +1 @@\n-one\n+two")), "{rows:?}");

    let end = tools.prompt(&world, &Surface::default(), "tool picture {}").await;
    assert_eq!(completed_text(&end), "result:a picture images=1");
}

#[tokio::test]
async fn a_file_backed_tool_image_reaches_an_image_capable_agent_and_omits_for_a_text_only_agent() {
    use mixdog_agent::offload::{ImageCompactor, ImageOutcome};

    struct StoredImages(Mutex<std::collections::HashMap<String, Vec<u8>>>);

    #[async_trait]
    impl ImageCompactor for StoredImages {
        async fn import_blob(&self, reference: &str) -> Option<(String, String)> {
            self.0.lock().unwrap().contains_key(reference).then(|| (reference.to_owned(), "image/png".to_owned()))
        }

        async fn compact(&self, data: &str, mime: &str) -> ImageOutcome {
            let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data).expect("valid base64");
            let reference = "d".repeat(64);
            self.0.lock().unwrap().insert(reference.clone(), bytes);
            ImageOutcome::Stored { reference, mime: mime.to_owned(), note: None }
        }
    }

    #[async_trait]
    impl Attachments for StoredImages {
        async fn bytes(&self, reference: &str) -> Option<Vec<u8>> {
            self.0.lock().unwrap().get(reference).cloned()
        }
    }

    let store = Arc::new(StoredImages(Mutex::default()));
    let run_picture = |world: World, store: Arc<StoredImages>| async move {
        let tools = Tools::new(world.processes.clone());
        world.agents.bind_tools(tools.clone());
        let surface = Surface::default();
        let tokens = mixdog_rt::testing::tokens();
        let calls = Arc::new(HandedCalls::new(HandedParts {
            tools: ToolSet::new(tools.set.clone()),
            tool_env: ToolEnv {
                thread_id: thread(),
                turn_id: TurnId::from("turn-1"),
                cwd: AbsPath::new(std::env::temp_dir()).expect("an absolute temp dir"),
                surface: SurfaceKind::Lead,
                io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
                approvals: Arc::new(Cards(surface.clone())),
                files: Arc::new(MockFileService::default()),
                processes: tools.processes.clone(),
                progress: Arc::new(MockProgress::default()),
                deadline_of: None,
                notify: None,
                review: None,
            },
            gate: Arc::new(Witness(tools.seen.clone())),
            hooks: Some(Arc::new(Witness(tools.seen.clone()))),
            guards: Arc::new(mixdog_agent::env::NoGuards),
            reuse: None,
            clock: Arc::new(Zero),
            observer: Arc::new(mixdog_agent::env::NullObserver),
            mcp: None,
            live_cwd: None,
            artifacts: None,
            images: Some(store.clone()),
            failures: None,
            repeat: Default::default(),
            cancel: CancellationToken::new(),
            slot: None,
            asks: None,
            limits: None,
            hidden_agent: false,
            vision: None,
            reactions: None,
        }));
        let session = world.agents.session(&thread(), &world.preset, world.cwd(), None, Some("RULES".into())).await.expect("the agent starts");
        let context = TurnContext { calls: Some(calls), attachments: Some(store), ..world.context(CancellationToken::new()) };
        let end = within(
            "the turn",
            mixdog_acp::turn::run(&session, Arc::new(surface), Ask::Prompt(vec![json!({ "type": "text", "text": "tool picture {}" })]), context),
        )
        .await;
        completed_text(&end).to_owned()
    };

    // Image-capable agent receives the stored file-backed image as real MCP image content.
    let limit = mixdog_imaging::policy::IMAGE_TARGET_RAW_SIZE;
    let image_world = World::build(&[], |preset, _| preset.quirks.mcp_max_output_bytes = Some(limit));
    let seen = run_picture(image_world, store.clone()).await;
    assert_eq!(seen, "result:a picture images=1");

    // Agent advertising promptCapabilities.image = false receives no image block and a clear omission line.
    let no_image_world = World::build(&[("FAKE_AGENT_NO_IMAGES", "1")], |preset, _| preset.quirks.mcp_max_output_bytes = Some(limit));
    let omitted = run_picture(no_image_world, store).await;
    assert_eq!(omitted, format!("result:a picture\n{}", mixdog_acp::mcp::IMAGE_OMITTED_UNSUPPORTED));
}

#[tokio::test]
async fn a_stop_that_lands_while_a_calls_result_is_stored_still_leaves_the_call_its_result() {
    let (world, tools) = handing(&[]);
    let surface = Surface::default();
    let cancel = CancellationToken::new();
    // The turn's own surface refuses the result's row and the turn is stopped in that moment.
    *surface.0.stops_at_result.lock().unwrap() = Some(cancel.clone());
    let end = within("the turn", world.prompt_with(&thread(), &surface, "tool read {}", None, cancel, Some(tools.calls(&surface)))).await;
    assert_eq!(end, TurnEnd::Interrupted);
    let rows = surface.rows();
    let call = rows[0]["toolCalls"][0]["id"].clone();
    assert!(call.is_string() && rows.iter().any(|row| row["role"] == "tool" && row["toolCallId"] == call), "the stored call has no result: {rows:?}");
}

#[tokio::test]
async fn the_agents_own_plan_and_the_todo_tool_write_the_sessions_one_step_list() {
    let (world, tools) = handing(&[]);
    // The agent's own plan update is written into the session's list by the `todo` tool, as a call of that tool is.
    let surface = Surface::default();
    tools.prompt(&world, &surface, "stream").await;
    let plan = json!({ "op": "set", "items": [{ "content": "first", "status": "completed" }, { "content": "second", "status": "in_progress" }] });
    assert_eq!(*tools.ran.lock().unwrap(), [(thread(), "todo".to_owned(), plan.clone())]);
    let rows = surface.rows();
    let card = rows.iter().find_map(|row| row["toolCalls"].as_array()?.iter().find(|call| call["name"] == "todo")).expect("the plan's card");
    let row = rows.iter().find(|row| row["toolCallId"] == card["id"]).expect("the plan's result");
    assert_eq!((&card["arguments"], &row["content"]), (&plan, &json!(format!("todo ran with {plan}"))), "{rows:?}");

    // The tool itself, called by the agent, writes the same list: the newer of the two is what it shows.
    let next = json!({ "op": "set", "items": ["only"] });
    let end = tools.prompt(&world, &Surface::default(), &format!("tool todo {next}")).await;
    assert_eq!(completed_text(&end), format!("result:todo ran with {next}"));
    assert_eq!(tools.ran.lock().unwrap().last(), Some(&(thread(), "todo".to_owned(), next)));
}

#[tokio::test]
async fn a_handed_tools_approval_is_asked_on_the_sessions_card_and_a_refusal_reaches_the_agent() {
    let (world, tools) = handing(&[]);
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().extend([decided(json!({ "approved": false })), decided(json!({ "approved": true }))]);
    let end = tools.prompt(&world, &surface, r#"tool shell {"command":"ls"}"#).await;
    assert!(completed_text(&end).starts_with("error:"), "{end:?}");
    assert!(tools.ran.lock().unwrap().is_empty());
    let end = tools.prompt(&world, &surface, r#"tool shell {"command":"ls"}"#).await;
    assert_eq!(completed_text(&end), r#"result:shell ran with {"command":"ls"}"#);
    // The loop's approval wait asked on the session's card, for the call the card is of.
    let asks = surface.0.asks.lock().unwrap().clone();
    assert_eq!(asks.iter().map(|ask| ask.tool.as_deref()).collect::<Vec<_>>(), [Some("shell"), Some("shell")]);
    let rows = surface.rows();
    assert_eq!(asks[0].call_id.as_ref().map(|id| json!(id.as_str())), Some(rows[0]["toolCalls"][0]["id"].clone()), "{rows:?}");
    // The refused call has its card and its result as the approved one has.
    assert_eq!(cards(&surface), ["shell", "shell"]);
    assert_eq!(rows.iter().filter(|row| row["role"] == "tool").count(), 2, "{rows:?}");
}

/// A call of a Mixdog tool still running when the agent's deadline for it nears is answered before the deadline and goes
/// on as a background task of the session: the answer, which is also the call's row, names the task and the `task` tool,
/// and the turn ends while the call runs. The `task` tool lists the task as that tool's call. The same call made again
/// while it runs is answered with that task and not run again. Once the call ends its end is delivered to the session
/// as that tool's call, with its result, and the session's `task` tool gives that result.
#[tokio::test]
async fn a_call_still_running_near_the_agents_deadline_goes_on_as_a_task_whose_end_is_delivered_and_whose_result_the_task_tool_gives() {
    let (world, tools) = handing_in(World::build(&[], |preset, _| preset.quirks.mcp_call_deadline = Some(Duration::from_secs(2))));
    let surface = Surface::default();
    let call = format!(r#"tool {SLOW} {{"step":1}}"#);
    let end = tools.prompt(&world, &surface, &call).await;
    let told = completed_text(&end).strip_prefix("result:").expect("an answer that is no error").to_owned();
    let task = told.lines().find_map(|line| line.strip_prefix("task_id: ")).expect("the task").to_owned();
    assert_eq!(told, mixdog_acp::mcp::kept(SLOW, &task));
    let rows = surface.rows();
    assert_eq!((&rows[0]["toolCalls"][0]["name"], &rows[1]["role"], &rows[1]["content"]), (&json!(SLOW), &json!("tool"), &json!(told)), "{rows:?}");
    assert_eq!(AgentTasks::view(&tools.board, &thread(), &task).expect("the session's task").status, "running");
    let listed = tools.prompt(&world, &Surface::default(), r#"tool task {"action":"list"}"#).await;
    assert!(completed_text(&listed).contains(&format!("\n- {task} tool/{SLOW} running")), "{listed:?}");

    let again = tools.prompt(&world, &Surface::default(), &call).await;
    assert_eq!(completed_text(&again), format!("result:{}", mixdog_acp::mcp::kept_again(SLOW, &task)));

    tools.release.add_permits(1);
    within("the call's end", AgentTasks::settled(&tools.board, &task)).await;
    assert_eq!(tools.ran.lock().unwrap().iter().filter(|(_, name, _)| name == SLOW).count(), 1, "the call ran more than once");
    let delivered = within("the call's delivery", async {
        loop {
            if let Some(delivered) = tools.delivered.0.lock().unwrap().first().cloned() {
                return delivered;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let (owner, surface, delivered_task, status, notification) = delivered;
    assert_eq!((owner, surface.as_str(), delivered_task.as_str(), status.as_str()), (thread(), "tool", task.as_str(), "completed"));
    assert!(notification.contains(&format!("<summary>Tool call \"{SLOW}\" completed</summary>")), "{notification}");
    assert!(notification.contains("<result>\nslow ended with {\"step\":1}\n</result>"), "{notification}");
    let end = tools.prompt(&world, &Surface::default(), &format!(r#"tool task {{"action":"wait","task_id":"{task}"}}"#)).await;
    let got = completed_text(&end);
    assert!(got.starts_with(&format!("result:background task\ntask_id: {task}\nsurface: tool\ntool: {SLOW}\nstatus: completed\n")), "{got}");
    assert!(got.ends_with(r#"slow ended with {"step":1}"#), "{got}");
}

/// When `ask_user` hits `mcp_call_deadline` and hands off to a background task, its provisional tool row carries
/// `meta.backgroundPending: true` so the transcript keeps the question card open; once the background call finishes,
/// `settle_detached_result` amends that exact provisional row id with the real result before releasing the call.
#[tokio::test]
async fn backgrounded_ask_user_marks_pending_and_settles_provisional_row_on_completion() {
    let (world, tools) = handing_in(World::build(&[], |preset, _| preset.quirks.mcp_call_deadline = Some(Duration::from_secs(2))));
    let surface = Surface::default();
    let end = tools.prompt(&world, &surface, r#"tool ask_user {"question":"Push now?"}"#).await;
    let told = completed_text(&end).strip_prefix("result:").expect("an answer that is no error").to_owned();
    let task = told.lines().find_map(|line| line.strip_prefix("task_id: ")).expect("the task").to_owned();
    assert_eq!(told, mixdog_acp::mcp::kept_user_input("ask_user", &task));

    let commits: Vec<ItemCommit> = surface
        .events()
        .into_iter()
        .filter_map(|event| match event {
            Event::Commit(item) => Some(item),
            _ => None,
        })
        .collect();
    let provisional =
        commits.iter().find(|item| item.body["role"] == "tool" && item.body["content"] == json!(told)).expect("provisional ask_user tool row committed");
    assert_eq!(provisional.body["meta"]["backgroundPending"], json!(true), "provisional ask_user row must mark backgroundPending");
    assert!(surface.0.settled.lock().unwrap().is_empty(), "must not settle before background ask_user completes");

    tools.release.add_permits(1);
    within("ask_user background end", AgentTasks::settled(&tools.board, &task)).await;
    within("ask_user settled and released", async {
        loop {
            let changed = surface.0.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if !surface.0.settled.lock().unwrap().is_empty() && !surface.0.released.lock().unwrap().is_empty() {
                return;
            }
            changed.await;
        }
    })
    .await;

    let settled = surface.0.settled.lock().unwrap().clone();
    assert_eq!(settled.len(), 1, "exactly one detached settlement expected: {settled:?}");
    let (call_id, result_iid, body) = &settled[0];
    assert_eq!(result_iid.as_str(), provisional.iid.as_str(), "settlement targets the exact provisional row iid");
    assert_eq!(call_id.as_str(), provisional.body["toolCallId"].as_str().expect("toolCallId"));
    assert_eq!(body["content"], json!(r#"ask_user ended with {"question":"Push now?"}"#));
    assert!(body.get("meta").and_then(|meta| meta.get("backgroundPending")).is_none(), "settled body clears backgroundPending: {body}");
    assert!(surface.0.released.lock().unwrap().contains(call_id), "call released after settlement");
}

/// Regression for #535: once `ask_user` moves to a background task at `mcp_call_deadline`, the model cannot proceed
/// with follow-up tools in that same turn, cannot cancel the pending question via `task cancel` in either the same turn
/// or a later turn, and repeating the same `ask_user` call gets the user-input wait notice rather than running again;
/// the card stays open until the user answers.
#[tokio::test]
async fn backgrounded_ask_user_blocks_same_turn_followup_tools_and_cross_turn_task_cancel() {
    let (world, tools) = handing_in(World::build(&[], |preset, _| preset.quirks.mcp_call_deadline = Some(Duration::from_secs(2))));
    let surface = Surface::default();
    let turn = r#"calls ask_user {"question":"Push now?"} ;; read {"path":"a.txt"} ;; task {"action":"cancel","task_id":"$TASK"}"#;
    let end = tools.prompt(&world, &surface, turn).await;
    let said = completed_text(&end);
    let listed = AgentTasks::list(&tools.board, &thread());
    let [task] = listed.as_slice() else { panic!("one ask_user task: {listed:?}") };
    assert_eq!((task.operation.as_str(), task.status.as_str()), ("ask_user", "running"));
    assert!(said.contains(&mixdog_acp::mcp::kept_user_input("ask_user", &task.task_id)), "{said}");
    let expected_refusal = mixdog_acp::mcp::pending_user_input_refusal(&task.task_id);
    assert!(said.contains(&format!("error:{expected_refusal}")), "same-turn follow-up calls must be refused: {said}");
    assert!(!tools.ran.lock().unwrap().iter().any(|(_, name, _)| name == "read"), "follow-up tool must not execute while ask_user is waiting");
    assert!(surface.0.released.lock().unwrap().is_empty(), "ask_user call must remain open");

    // In a subsequent turn while the user still has not answered, `task cancel` is blocked by the board and repeating
    // the same `ask_user` returns the dedicated user-input wait notice.
    let cancel_turn = tools.prompt(&world, &Surface::default(), &format!(r#"tool task {{"action":"cancel","task_id":"{}"}}"#, task.task_id)).await;
    let cancel_said = completed_text(&cancel_turn);
    assert!(cancel_said.starts_with("error:") && cancel_said.contains("waiting for user input"), "cross-turn task cancel must be refused: {cancel_said}");
    assert_eq!(AgentTasks::view(&tools.board, &thread(), &task.task_id).expect("still tracked").status, "running");
    assert!(surface.0.released.lock().unwrap().is_empty(), "cross-turn task cancel must not release ask_user");

    let again = tools.prompt(&world, &Surface::default(), r#"tool ask_user {"question":"Push now?"}"#).await;
    assert_eq!(completed_text(&again), format!("result:{}", mixdog_acp::mcp::kept_again_user_input("ask_user", &task.task_id)));
    assert_eq!(tools.ran.lock().unwrap().iter().filter(|(_, name, _)| name == "ask_user").count(), 1);

    // Once the user answers, the background call completes and settles normally.
    tools.release.add_permits(1);
    within("ask_user background end", AgentTasks::settled(&tools.board, &task.task_id)).await;
    assert_eq!(AgentTasks::view(&tools.board, &thread(), &task.task_id).expect("settled").status, "completed");
}

/// A call gone on as a background task holds nothing the turn's later calls need: the calls the agent makes after it in
/// the same turn run at once, a `task cancel` of that very task included. The cancel stops the call, and its end closes
/// what it still asks the person.
#[tokio::test]
async fn a_call_gone_on_as_a_task_leaves_the_turns_later_calls_free_and_a_cancel_of_it_ends_it() {
    let (world, tools) = handing_in(World::build(&[], |preset, _| preset.quirks.mcp_call_deadline = Some(Duration::from_secs(2))));
    let surface = Surface::default();
    let turn = format!(r#"calls {SLOW} {{}} ;; read {{"path":"a.txt"}} ;; task {{"action":"cancel","task_id":"$TASK"}}"#);
    let end = tools.prompt(&world, &surface, &turn).await;
    let said = completed_text(&end);
    let listed = AgentTasks::list(&tools.board, &thread());
    let [task] = listed.as_slice() else { panic!("one task: {listed:?}") };
    assert_eq!((task.operation.as_str(), task.status.as_str()), (SLOW, "cancelled"));
    assert!(said.contains(&mixdog_acp::mcp::kept(SLOW, &task.task_id)), "{said}");
    assert!(said.contains("\nresult:read ran with {\"path\":\"a.txt\"}\n"), "the next call did not run at once: {said}");
    assert!(said.ends_with(&format!("task_id: {}\ncancelled: tool/{SLOW}", task.task_id)), "the cancel did not run at once: {said}");
    let call = surface.rows()[0]["toolCalls"][0]["id"].as_str().expect("the call's id").to_owned();
    let released = within("the call's end", async {
        loop {
            if let Some(released) = surface.0.released.lock().unwrap().first().cloned() {
                return released;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert_eq!(released, call);
}

/// A call gone on as a background task keeps its result whole: the image it ends with is given by the `task` tool with
/// the text, to the agent and to the session's row of the read alike.
#[tokio::test]
async fn a_call_gone_on_as_a_task_keeps_the_images_of_its_result() {
    let (world, tools) = handing_in(World::build(&[], |preset, _| preset.quirks.mcp_call_deadline = Some(Duration::from_secs(2))));
    let end = tools.prompt(&world, &Surface::default(), &format!(r#"tool {SLOW} {{"picture":true}}"#)).await;
    let task = completed_text(&end).lines().find_map(|line| line.strip_prefix("task_id: ")).expect("the task").to_owned();
    tools.release.add_permits(1);
    within("the call's end", AgentTasks::settled(&tools.board, &task)).await;
    let surface = Surface::default();
    let end = tools.prompt(&world, &surface, &format!(r#"tool task {{"action":"read","task_id":"{task}"}}"#)).await;
    let got = completed_text(&end);
    assert!(got.contains("slow ended with {\"picture\":true}\n[an image of the result: `task` read of this task gives it]"), "{got}");
    assert!(got.ends_with(" images=1"), "{got}");
    let rows = surface.rows();
    let row = rows.iter().find(|row| row["role"] == "tool").expect("the read's row");
    assert!(row["content"].as_array().is_some_and(|parts| parts.iter().any(|part| part["type"] == "image")), "{rows:?}");
}

/// A call gone on as a background task that ends with no output is delivered with an empty result, not the stored form
/// of one.
#[tokio::test]
async fn a_call_gone_on_as_a_task_that_ends_with_no_output_is_delivered_without_its_stored_form() {
    let (world, tools) = handing_in(World::build(&[], |preset, _| preset.quirks.mcp_call_deadline = Some(Duration::from_secs(2))));
    let end = tools.prompt(&world, &Surface::default(), &format!(r#"tool {SLOW} {{"silent":true}}"#)).await;
    let task = completed_text(&end).lines().find_map(|line| line.strip_prefix("task_id: ")).expect("the task").to_owned();
    tools.release.add_permits(1);
    within("the call's end", AgentTasks::settled(&tools.board, &task)).await;
    let notification = within("the call's delivery", async {
        loop {
            if let Some((.., notification)) = tools.delivered.0.lock().unwrap().first().cloned() {
                return notification;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(notification.contains(&format!("<summary>Tool call \"{SLOW}\" completed</summary>")), "{notification}");
    assert!(!notification.contains("\"images\""), "{notification}");
}

/// A `task` wait under an agent's deadline ends before the deadline as it ends at its own ceiling: the agent is answered
/// by the `task` tool itself with the task still running, and the wait does not go on as a task of its own.
#[tokio::test]
async fn a_task_wait_under_the_agents_deadline_answers_the_task_still_running_before_it() {
    let (world, tools) = handing_in(World::build(&[], |preset, _| preset.quirks.mcp_call_deadline = Some(Duration::from_secs(5))));
    let owner = JobOwner { caller_session_id: Some(thread().as_str().to_owned()), ..JobOwner::default() };
    let task = tools.board.register(NewJob { operation: "probe".to_owned(), owner, ..NewJob::default() }).expect("a task");
    // The wait asks for an hour, and `task` waits 300 s by default: the turn ends within the agent's deadline and the start
    // of its process.
    let asked = std::time::Instant::now();
    let end = tools.prompt(&world, &Surface::default(), &format!(r#"tool task {{"action":"wait","task_id":"{task}","timeout_ms":3600000}}"#)).await;
    assert!(asked.elapsed() < Duration::from_secs(30), "the wait outlasted the agent's deadline");
    let got = completed_text(&end);
    assert!(got.starts_with(&format!("result:background task\ntask_id: {task}\nsurface: tool\ntool: probe\nstatus: running\n")), "{got}");
    assert!(
        got.ends_with("\n\nWait ceiling reached; task still running and its result is delivered automatically. If periodic reports were requested, write the user-facing report now; otherwise continue independent work or end the turn."),
        "{got}"
    );
    assert_eq!(AgentTasks::list(&tools.board, &thread()).len(), 1, "the wait went on as a task of its own");
}

/// An agent that waits for every call to end is answered with the call's result when it ends, and no call of its goes
/// on as a task.
#[tokio::test]
async fn an_agent_that_waits_for_every_call_is_answered_with_its_result_when_it_ends() {
    let (world, tools) = handing_in(World::build(&[], |preset, _| preset.quirks.mcp_call_deadline = None));
    let release = async {
        within("the call", async {
            while tools.ran.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        tools.release.add_permits(1);
    };
    let (surface, call) = (Surface::default(), format!("tool {SLOW} {{}}"));
    let (end, ()) = tokio::join!(tools.prompt(&world, &surface, &call), release);
    assert_eq!(completed_text(&end), "result:slow ended with {}");
    assert!(AgentTasks::list(&tools.board, &thread()).is_empty());
}

#[tokio::test]
async fn a_session_handed_the_tools_has_the_agent_definition_without_the_clis_own_tools_written_for_its_start() {
    let (world, _tools) = handing(&[]);
    let end = within("the definition", world.prompt(&thread(), &Surface::default(), "definition", None, CancellationToken::new())).await;
    let text = completed_text(&end).strip_prefix("definition=").expect("the definition").to_owned();
    assert!(text.contains("\ntools: []\n"), "{text}");
    // Every tool the session's server lists is declared to the model with its schema.
    let end = within("the tools", world.prompt(&thread(), &Surface::default(), "tools", None, CancellationToken::new())).await;
    let names = completed_text(&end).strip_prefix("tools=").expect("the tools").to_owned();
    assert!(names.contains("read"), "{names}");
    for name in names.split(',') {
        assert!(text.contains(&format!("      \"{name}\":\n        eager: true\n")), "{name} in {text}");
    }
}

#[tokio::test]
async fn an_agent_that_takes_no_http_server_reaches_the_tools_through_the_bridge_program() {
    let (world, tools) = handing(&[("FAKE_AGENT_STDIO_MCP", "1")]);
    let end = within("the servers", world.prompt(&thread(), &Surface::default(), "servers", None, CancellationToken::new())).await;
    let servers: Value = serde_json::from_str(completed_text(&end).strip_prefix("servers=").expect("the servers")).expect("JSON");
    assert_eq!((&servers[0]["name"], &servers[0]["args"], servers[0].get("url")), (&json!("mixdog"), &json!(["mcp-bridge"]), None));
    let end = tools.prompt(&world, &Surface::default(), r#"tool read {"path":"b.txt"}"#).await;
    assert_eq!(completed_text(&end), r#"result:read ran with {"path":"b.txt"}"#);
    assert_eq!(tools.ran.lock().unwrap().len(), 1);
}

#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "a test's own blocking client")]
async fn the_tool_server_answers_its_agent_alone_and_ends_with_the_agents_process() {
    let (world, _tools) = handing(&[]);
    let end = within("the servers", world.prompt(&thread(), &Surface::default(), "servers", None, CancellationToken::new())).await;
    let servers: Value = serde_json::from_str(completed_text(&end).strip_prefix("servers=").expect("the servers")).expect("JSON");
    let url = servers[0]["url"].as_str().expect("an HTTP server");
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    let port: u16 = url.split(':').nth(2).and_then(|rest| rest.split('/').next()).and_then(|port| port.parse().ok()).expect("the port");
    let token = servers[0]["headers"][0]["value"].as_str().and_then(|value| value.strip_prefix("Bearer ")).expect("the token").to_owned();
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }).to_string();
    let post = |token: String, message: String| tokio::task::spawn_blocking(move || mixdog_acp::mcp_bridge::post(port, &token, &message));

    let listed = within("the listing", post(token.clone(), list.clone())).await.expect("joined").expect("answered").expect("a body");
    assert!(listed.contains(r#""name":"read""#), "{listed}");
    let refused = within("the refusal", post("not-the-token".to_owned(), list.clone())).await.expect("joined").expect_err("refused");
    assert!(refused.to_string().contains("401"), "{refused}");

    // The server is the process's: it is gone once the agent is.
    let session = world.agents.running(&thread()).expect("the session's agent");
    world.agents.release(&thread());
    within("the agent's exit", session.connection.exited().cancelled()).await;
    within("the server's end", async {
        while post(token.clone(), list.clone()).await.expect("joined").is_ok() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_session_whose_tools_are_not_bound_hands_its_agent_no_server() {
    let world = World::new(&[]);
    let end = within("the servers", world.prompt(&thread(), &Surface::default(), "servers", None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "servers=[]");
}

/// A world whose CLI is on no `PATH`: the installer puts it under `FAKE_HOME`.
fn uninstalled(settings: &[(&str, &str)]) -> World {
    World::build(settings, make_uninstalled)
}

/// `preset`, a CLI of the world in `dir`, on no `PATH`: its installer puts it under `FAKE_HOME`.
fn make_uninstalled(preset: &mut AgentPreset, dir: &std::path::Path) {
    let installed = format!("bin/fake-agy{}", std::env::consts::EXE_SUFFIX);
    preset.distribution = Distribution::Cli {
        installer: Some(Command {
            program: mixdog_testkit::bin_exe!("mixdog-acp-fake-agent"),
            args: vec!["install-into".into(), dir.join("home").join(&installed).to_string_lossy().into_owned()],
        }),
        installed_at: vec![Location { env: Some("FAKE_HOME".into()), path: installed }],
        update_args: Some(vec!["update".into()]),
    };
    preset.command = "mixdog-acp-no-such-cli".into();
}

/// A world whose CLI is on no `PATH` and under no variable's folder: it is found only as the file it is, as in a folder
/// a package manager links its programs into.
fn found_only_as_its_file(settings: &[(&str, &str)]) -> World {
    World::build(settings, |preset, _| {
        let fake = std::mem::replace(&mut preset.command, "mixdog-acp-no-such-cli".into());
        preset.distribution = Distribution::Cli { installer: None, installed_at: vec![Location { env: None, path: fake }], update_args: None };
    })
}

#[tokio::test]
async fn a_missing_cli_is_installed_by_the_feature_and_found_without_a_restart() {
    let world = uninstalled(&[]);
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["canInstall"]), (&json!("notInstalled"), &json!(true)));
    assert_eq!(world.logged("install"), 0, "a check installs nothing");

    within("the install", world.agents.install()).await.expect("the install");
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["version"], &agent["lastError"]), (&json!("ready"), &json!("1.5.1"), &Value::Null));
    assert_eq!(world.logged("install"), 1);
    // A session starts on the CLI where the installer put it.
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1"), "{end:?}");
}

#[tokio::test]
async fn a_failed_install_says_what_failed() {
    let world = uninstalled(&[("FAKE_AGENT_INSTALL_FAILS", "no route to the download server")]);
    let failed = within("the install", world.agents.install()).await.expect_err("the install fails");
    assert_eq!(failed, "Antigravity could not be installed: no route to the download server");
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!(agent["state"], "notInstalled");
    assert_eq!(agent["lastError"], json!({ "action": "install", "message": "no route to the download server" }));
    world.all_exited().await;
}

#[tokio::test]
async fn turning_the_feature_off_ends_a_running_install_at_once() {
    let world = uninstalled(&[("FAKE_AGENT_INSTALL_HANGS", "1")]);
    let installing = world.agents.install();
    let off = async {
        while world.logged("install") == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(world.agents.status()["agents"][0]["state"], "installing");
        // The switch is written and the value read again, as the settings call does while the install call still waits.
        world.enabled.store(false, Ordering::SeqCst);
        assert_eq!(world.agents.status()["agents"][0]["state"], "off");
    };
    let (installed, ()) = within("the install's end", async { tokio::join!(installing, off) }).await;
    assert_eq!(installed, Err("ACP agents were turned off before the install ended.".to_owned()));
    world.all_exited().await;
    assert_eq!(world.logged("install"), 1);
}

#[tokio::test]
async fn a_newer_version_is_fetched_at_the_features_check_and_never_under_a_running_session() {
    let world = World::new(&[("FAKE_AGENT_VERSION", "1.5.1"), ("FAKE_AGENT_UPDATE_TO", "1.6.0")]);
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["version"]), (&json!("ready"), &json!("1.6.0")));
    assert_eq!(world.logged("update"), 1);

    // A session's agent runs on the CLI: a check leaves the CLI as it is.
    within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert_eq!(world.checked().await["state"], "ready");
    assert_eq!(world.logged("update"), 1);

    let session = world.agents.running(&thread()).expect("the session's agent");
    world.agents.release(&thread());
    within("the agent's exit", session.connection.exited().cancelled()).await;
    world.checked().await;
    assert_eq!(world.logged("update"), 2);
}

#[tokio::test]
async fn a_failed_update_keeps_the_working_cli_and_is_reported_once() {
    let world = World::new(&[("FAKE_AGENT_UPDATE_FAILS", "the download was interrupted")]);
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["version"]), (&json!("ready"), &json!("1.5.1")));
    assert_eq!(agent["lastError"], json!({ "action": "update", "message": "the download was interrupted" }));
    assert_eq!(world.logged("update"), 1, "a failed update is not tried again by the check that ran it");
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
}

/// The official server's install is the agent's first step (#423): where its build cannot be had, the install ends there,
/// telling why, and the CLI after it is not installed but waits on that step. Where the official server does not run on
/// this system, the CLI's step is the agent's only one, and is installed.
#[tokio::test]
async fn an_install_whose_official_step_fails_installs_no_cli_after_it() {
    let mut world = World::of(&["antigravity", "antigravity-cli"], &[], |_, dir| {
        #[allow(clippy::disallowed_methods, reason = "a test removes the build it installed")]
        std::fs::remove_file(dir.join("acp-agents").join("bin").join("antigravity").join("installed.json")).expect("the install");
    });
    let dir = world.dir.path().to_path_buf();
    make_uninstalled(&mut world.presets[1], &dir);
    world.restart();
    let failed = within("the install", world.agents.install()).await.expect_err("the official server's install fails");
    assert_eq!(failed, "Antigravity could not be installed: the registry cannot be reached");
    within("the CLI's look", world.agents.look(&world.presets[1])).await;
    let agents = world.agents.status()["agents"].clone();
    assert_eq!(
        (&agents[0]["state"], &agents[0]["lastError"]["action"], &agents[1]["state"]),
        (&json!("notInstalled"), &json!("install"), &json!("waiting")),
        "{agents}"
    );
    assert_eq!(world.logged("install"), 0, "the CLI's installer never ran");

    let mut unsupported = World::of(&["antigravity", "antigravity-cli"], &[], |preset, _| {
        if let Distribution::Registry { supported, .. } = &mut preset.distribution {
            *supported = false;
        }
    });
    let dir = unsupported.dir.path().to_path_buf();
    make_uninstalled(&mut unsupported.presets[1], &dir);
    unsupported.restart();
    within("the install", unsupported.agents.install()).await.expect("the CLI's step is installed");
    let agents = unsupported.agents.status()["agents"].clone();
    assert_eq!((&agents[0]["state"], &agents[1]["state"]), (&json!("unsupported"), &json!("ready")), "{agents}");
    assert_eq!(unsupported.logged("install"), 1);
}

/// Connecting Antigravity on a clean machine the official server runs on takes its steps in order (#423): the install
/// installs the official server and ends at its Gemini sign-in, with nothing of the CLI installed, updated or started and
/// the CLI's sign-in refused for it; once that sign-in settled with its models, the CLI is looked at again, and the next
/// install installs it.
#[tokio::test]
async fn connecting_antigravity_takes_the_gemini_step_before_anything_of_the_cli() {
    let models = json!([{ "modelId": "gemini-a", "name": "Gemini A" }, { "modelId": "claude-opus-5-5", "name": "Claude Opus 5.5" }]).to_string();
    let settings = [("FAKE_AGENT_MODELS", models.as_str()), ("FAKE_AGENT_AUTH_UNTIL", "signed-in-on-the-page")];
    let mut world = World::of(&["antigravity", "antigravity-cli"], &settings, |_, dir| {
        #[allow(clippy::disallowed_methods, reason = "a clean machine: no build of the official server, no sign-in, nothing it told")]
        {
            std::fs::remove_file(dir.join("acp-agents").join("bin").join("antigravity").join("installed.json")).expect("the install");
            std::fs::remove_dir_all(home_of(dir, "antigravity").join("antigravity-acp")).expect("the home's sign-in");
            std::fs::remove_file(probe_cache(dir)).expect("what it told");
        }
    });
    let dir = world.dir.path().to_path_buf();
    make_uninstalled(&mut world.presets[1], &dir);
    world.restart();
    world.registry.offer("1.5.2", ARCHIVE);
    let cli = world.presets[1].clone();

    within("the install", world.agents.install()).await.expect("the install ends at the Gemini sign-in");
    let agents = world.agents.status()["agents"].clone();
    assert_eq!((&agents[0]["state"], &agents[1]["state"]), (&json!("signedOut"), &json!("waiting")), "{agents}");
    let step = "Finish Antigravity's step 1 first: Antigravity is signed out. Sign in to it in Settings.";
    assert_eq!(agents[1]["message"], step);
    assert_eq!(world.registry.downloads(), [ARCHIVE]);
    let refused = within("the CLI's sign-in", world.agents.begin_login(&cli)).await.err();
    assert_eq!(refused.as_deref(), Some(step));
    assert!(world.log().is_empty(), "nothing of the CLI ran: {:?}", world.log());

    let login = within("the Gemini sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    #[allow(clippy::disallowed_methods, reason = "the user signs in on the page")]
    std::fs::write(world.dir.path().join("signed-in-on-the-page"), "").expect("the sign-in");
    assert_eq!(login_state(login.as_ref(), LoginState::is_terminal).await, LoginState::Done { account: None });
    assert_eq!(within("the sign-in's settle", (world.agents.settle_login(&world.preset))(true)).await, Ok(true));
    assert_eq!(within("the CLI's check", world.agents.look(&cli)).await, Some(Readiness::NotInstalled));
    assert_eq!(world.logged("install"), 0, "a check installs nothing");

    within("the CLI's install", world.agents.install()).await.expect("the CLI's step is installed");
    let agents = world.agents.status()["agents"].clone();
    assert_eq!((&agents[0]["state"], &agents[1]["state"]), (&json!("ready"), &json!("ready")), "{agents}");
    assert_eq!(world.logged("install"), 1);
}

/// A CLI installed and signed in while the official server is not (a profile of v1.5.0) is used as it was (#423): after
/// the first look Settings starts and after a check again, it is ready, the picker lists its models and a turn runs on
/// it, while Settings names the Gemini step as still to do. One not signed in yet is not signed in before that step.
#[tokio::test]
async fn a_cli_signed_in_before_the_gemini_step_serves_as_it_did_and_a_signed_out_one_waits_on_it() {
    let models = json!([{ "modelId": "gemini-a", "name": "Gemini A" }, { "modelId": "claude-opus-5-5", "name": "Claude Opus 5.5" }]).to_string();
    let no_official = |_: &mut AgentPreset, dir: &std::path::Path| {
        #[allow(clippy::disallowed_methods, reason = "a machine the official server was never installed on")]
        std::fs::remove_file(dir.join("acp-agents").join("bin").join("antigravity").join("installed.json")).expect("the install");
    };
    let world = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_MODELS", models.as_str())], no_official);
    let cli = world.presets[1].clone();
    for first in [true, false] {
        if first {
            world.agents.status();
        } else {
            world.agents.recheck();
        }
        assert!(matches!(within("the CLI's check", world.agents.look(&cli)).await, Some(Readiness::Ready { .. })));
        let agents = world.agents.status()["agents"].clone();
        assert_eq!((&agents[0]["state"], &agents[1]["state"]), (&json!("notInstalled"), &json!("ready")), "{agents}");
        let rows = world.agents.picker_rows();
        let listed: Vec<(&str, &str)> = rows.iter().map(|row| (row["provider"].as_str().unwrap(), row["id"].as_str().unwrap())).collect();
        assert_eq!(listed, [("acp-antigravity-cli", "claude-opus-5-5")]);
        let end = within("the turn", world.serve_on(&cli, "claude-opus-5-5")).await;
        assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    }

    let signed_out = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_SIGNED_OUT", "1")], no_official);
    let cli = signed_out.presets[1].clone();
    let found = within("the CLI's check", signed_out.agents.look(&cli)).await;
    let Some(Readiness::Waiting { message }) = found else { panic!("the CLI waits on the Gemini step: {found:?}") };
    assert!(message.starts_with("Finish Antigravity's step 1 first: "), "{message}");
    let refused = within("the CLI's sign-in", signed_out.agents.begin_login(&cli)).await.err();
    assert_eq!(refused, Some(message));
    signed_out.all_exited().await;
    assert_eq!(signed_out.logged("login"), 0, "{:?}", signed_out.log());
}

/// The CLI waits on nothing of the official server's check (#423): while that check never ends (an update of the
/// official server whose download never finishes), a turn on the CLI's route completes and the picker lists the CLI's
/// models, the CLI's own check having taken the official server as not checked yet.
#[tokio::test]
async fn a_turn_on_the_cli_waits_on_nothing_of_an_official_check_that_never_ends() {
    let models = json!([{ "modelId": "gemini-a", "name": "Gemini A" }, { "modelId": "claude-opus-5-5", "name": "Claude Opus 5.5" }]).to_string();
    let world = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_MODELS", models.as_str())], |_, _| {});
    world.registry.offer("1.5.9", ARCHIVE);
    world.registry.hangs.store(true, Ordering::SeqCst);
    let downloading = world.registry.entered.notified();
    tokio::pin!(downloading);
    downloading.as_mut().enable();
    world.agents.status();
    within("the official server's download", downloading).await;

    let cli = world.presets[1].clone();
    let end = within("the turn", world.serve_on(&cli, "claude-opus-5-5")).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    let rows = world.agents.picker_rows();
    let listed: Vec<(&str, &str)> = rows.iter().map(|row| (row["provider"].as_str().unwrap(), row["id"].as_str().unwrap())).collect();
    assert_eq!(listed, [("acp-antigravity-cli", "claude-opus-5-5")]);
    assert_eq!(world.agents.status()["agents"][0]["state"], "updating", "the official server's check is still under way");
}

#[tokio::test]
async fn a_cli_on_no_path_and_under_no_variables_folder_is_found_as_the_file_it_is() {
    let world = found_only_as_its_file(&[]);
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["version"]), (&json!("ready"), &json!("1.5.1")), "{agent}");
}

/// A sign-in begun before any check runs the CLI where a look finds it, not a command `PATH` does not have.
#[tokio::test]
async fn a_sign_in_begun_before_any_check_runs_the_cli_where_it_is_found() {
    let world = found_only_as_its_file(&[("FAKE_AGENT_SIGNED_OUT", "1")]);
    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts on the CLI found");
    let shown = login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    assert!(matches!(shown, LoginState::Authorize { .. }), "{shown:?}");
    login.cancel();
    assert_eq!(login_state(login.as_ref(), LoginState::is_terminal).await, LoginState::Cancelled);
    world.all_exited().await;
}

/// A CLI sign-in begun while the agents are on, switched off while it still looks for the CLI, starts nothing (#419).
#[tokio::test]
async fn a_cli_sign_in_switched_off_while_it_looks_for_the_cli_starts_nothing() {
    let world = World::new(&[("FAKE_AGENT_INIT_UNTIL", "initialize-answers")]);
    let begun = world.agents.begin_login(&world.preset);
    let off = async {
        world.logs("initialize").await;
        world.enabled.store(false, Ordering::SeqCst);
        world.agents.status();
    };
    let (begun, ()) = within("the sign-in's start", async { tokio::join!(begun, off) }).await;
    assert_eq!(begun.err().as_deref(), Some("ACP agents were turned off before the sign-in started."));
    world.all_exited().await;
    assert_eq!(world.logged("login"), 0, "{:?}", world.log());
}

/// An update that never ends holds no turn: the turn ends it, and runs on the CLI as it was before it.
#[tokio::test]
async fn a_turn_ends_an_update_that_never_ends_and_runs_on_the_cli_as_it_was() {
    let world = World::new(&[("FAKE_AGENT_UPDATE_HANGS", "1")]);
    world.agents.recheck();
    world.logs("update").await;
    assert_eq!(world.agents.status()["agents"][0]["state"], "updating");
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1"), "{end:?}");
    assert_eq!(world.agents.status()["agents"][0]["state"], "ready");
    // The update ended with its check: once the session's agent is gone, nothing of it runs.
    let session = world.agents.running(&thread()).expect("the session's agent");
    world.agents.release(&thread());
    within("the agent's exit", session.connection.exited().cancelled()).await;
    world.all_exited().await;
    assert_eq!(world.logged("update"), 1);
}

/// A turn that ends the update the Gemini step's end started (#423) starts nothing more of the CLI than its own agent:
/// the check it ended starts no other.
#[tokio::test]
async fn a_turn_that_ends_the_update_after_the_gemini_step_starts_no_further_cli_run() {
    let models = json!([{ "modelId": "gemini-a", "name": "Gemini A" }, { "modelId": "claude-opus-5-5", "name": "Claude Opus 5.5" }]).to_string();
    let world = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_MODELS", models.as_str()), ("FAKE_AGENT_UPDATE_HANGS", "1")], |_, _| {});
    let cli = world.presets[1].clone();
    // Looked at before the official server was, the CLI is ready with its update held back on the Gemini step.
    assert!(matches!(within("the CLI's look", world.agents.look(&cli)).await, Some(Readiness::Ready { .. })));
    // That step found done, the update it held back runs.
    within("the official server's look", world.agents.look(&world.preset)).await;
    world.logs("update").await;
    let (versions, starts) = (world.logged("version"), world.logged("start acp"));

    let end = within("the turn", world.serve_on(&cli, "claude-opus-5-5")).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    world.agents.release(&thread());
    world.all_exited().await;
    assert_eq!((world.logged("version"), world.logged("start acp")), (versions, starts + 1), "{:?}", world.log());
}

/// A version run that fails is a failed check in the CLI's own words, whatever version it printed beside them.
#[tokio::test]
async fn a_version_run_that_fails_is_a_failed_check_in_the_clis_words() {
    let why = "error while loading shared libraries: libsecret-1.so.0";
    let world = World::new(&[("FAKE_AGENT_VERSION_FAILS", why)]);
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["message"]), (&json!("failed"), &json!(why)), "{agent}");
    assert_eq!(world.logged("start acp"), 0, "a CLI whose version run failed is not started");
}

/// What changes the account an agent's quota was read of (a sign-in settled, a sign-out, the feature turned off) reaches
/// the callback bound for it, with the agent's id; only the settled sign-in asks for the next reading to be taken at
/// once. A sign-in begun changes nothing until it settles: the account and its reading stay.
#[tokio::test]
async fn each_change_of_an_agents_account_reaches_the_bound_callback() {
    let world = World::new(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let told: Arc<Mutex<Vec<(String, AccountEvent)>>> = Arc::default();
    world.agents.bind_account_change({
        let told = told.clone();
        Arc::new(move |id: &str, event: AccountEvent| told.lock().unwrap().push((id.to_owned(), event)))
    });
    let id = world.preset.id.clone();
    let seen = || told.lock().unwrap().clone();

    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    assert_eq!(seen(), [], "a sign-in begun");
    login.cancel();

    // The look the settle makes finds the CLI ready (askable), then the sign-in is told.
    assert_eq!(within("the sign-in's settle", (world.agents.settle_login(&world.preset))(true)).await, Ok(true));
    assert_eq!(seen(), [(id.clone(), AccountEvent::Askable), (id.clone(), AccountEvent::SignedIn)], "a sign-in settled");

    assert_eq!(within("the sign-out", world.agents.sign_out(&world.preset)).await, Ok(()));
    let after_sign_out = seen();
    assert!(after_sign_out.len() > 2 && after_sign_out[2..].iter().all(|told| told == &(id.clone(), AccountEvent::Left)), "a sign-out: {after_sign_out:?}");

    let before_off = after_sign_out.len();
    world.enabled.store(false, Ordering::SeqCst);
    world.agents.status();
    assert_eq!(seen()[before_off..], [(id, AccountEvent::Left)], "the feature turned off");
}

/// A turn that finds the CLI signed out, which the user did outside the app, is the account leaving: the bound callback
/// is told it as a sign-out is, and the agent has no quota to report from then on.
#[tokio::test]
async fn a_turn_whose_open_finds_the_cli_signed_out_tells_the_bound_callback_the_account_left() {
    let world = World::new(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let told: Arc<Mutex<Vec<AccountEvent>>> = Arc::default();
    world.agents.bind_account_change({
        let told = told.clone();
        Arc::new(move |_: &str, event: AccountEvent| told.lock().unwrap().push(event))
    });
    assert!(world.agents.reports_usage(&world.preset));

    #[allow(clippy::disallowed_methods, reason = "a test signs the fake agent out as the user would outside the app")]
    std::fs::write(world.dir.path().join("signed-out"), "signed out").expect("the fake's sign-out");
    let end = world.ask(&Surface::default(), "hello", Turns::default()).await;
    assert!(matches!(end, TurnEnd::Failed { code: Some(-32000), .. }), "{end:?}");

    assert_eq!(world.agents.status()["agents"][0]["state"], "signedOut");
    let told = told.lock().unwrap().clone();
    assert!(!told.is_empty() && told.iter().all(|event| *event == AccountEvent::Left), "{told:?}");
    assert!(!world.agents.reports_usage(&world.preset));
}

/// A check that finds the CLI ready tells the core its quota can be asked now; one that finds it signed out tells
/// it the account is gone. A check that ends with nothing says nothing.
#[tokio::test]
async fn a_check_that_finds_the_cli_ready_or_signed_out_is_told_to_the_bound_callback() {
    let world = World::new(&[]);
    let told: Arc<Mutex<Vec<AccountEvent>>> = Arc::default();
    world.agents.bind_account_change({
        let told = told.clone();
        Arc::new(move |_: &str, event: AccountEvent| told.lock().unwrap().push(event))
    });
    assert_eq!(world.checked().await["state"], "ready");
    assert_eq!(*told.lock().unwrap(), [AccountEvent::Askable]);

    let signed_out = World::new(&[("FAKE_AGENT_SIGNED_OUT", "1")]);
    let told: Arc<Mutex<Vec<AccountEvent>>> = Arc::default();
    signed_out.agents.bind_account_change({
        let told = told.clone();
        Arc::new(move |_: &str, event: AccountEvent| told.lock().unwrap().push(event))
    });
    assert_eq!(signed_out.checked().await["state"], "signedOut");
    assert_eq!(*told.lock().unwrap(), [AccountEvent::Left]);
}

async fn login_state(login: &dyn LoginSession, reached: impl Fn(&LoginState) -> bool) -> LoginState {
    within("the sign-in's state", async {
        loop {
            let state = login.state();
            if reached(&state) || login.next().await.is_none() {
                return login.state();
            }
        }
    })
    .await
}

#[tokio::test]
async fn a_sign_in_shows_the_clis_page_takes_its_code_and_leaves_the_agent_ready() {
    let world = World::new(&[("FAKE_AGENT_SIGNED_OUT", "1")]);
    assert_eq!(world.checked().await["state"], "signedOut");

    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    let shown = login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    let page = "https://accounts.example/o/oauth2/auth?state=fake".to_owned();
    assert_eq!(shown, LoginState::Authorize { url: page.clone(), manual_url: Some(page) });
    login.provide(LoginInput::AuthorizationCode("good-code".into())).await.expect("the code is taken");
    assert_eq!(login_state(login.as_ref(), LoginState::is_terminal).await, LoginState::Done { account: None });

    // The state moves with no toggle: the next look finds the CLI signed in.
    let found = within("the look", world.agents.look(&world.preset)).await;
    assert!(matches!(found, Some(Readiness::Ready { .. })), "{found:?}");
    assert_eq!(world.agents.status()["agents"][0]["state"], "ready");
}

#[tokio::test]
async fn a_refused_and_a_cancelled_sign_in_are_told_apart_and_leave_no_process() {
    let world = World::new(&[("FAKE_AGENT_SIGNED_OUT", "1")]);
    let refused = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    login_state(refused.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    refused.provide(LoginInput::AuthorizationCode("wrong".into())).await.expect("the code is taken");
    let ended = login_state(refused.as_ref(), LoginState::is_terminal).await;
    assert_eq!(ended, LoginState::Failed(LoginFailure::Failed { code: "agentLogin".into(), message: "The code was not accepted.".into() }));

    let cancelled = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    login_state(cancelled.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    cancelled.cancel();
    assert_eq!(login_state(cancelled.as_ref(), LoginState::is_terminal).await, LoginState::Cancelled);
    world.all_exited().await;
    assert_eq!(world.checked().await["state"], "signedOut");
}

#[tokio::test]
async fn a_check_of_a_cli_that_never_answers_ends_with_the_feature_and_leaves_no_process() {
    let world = World::new(&[("FAKE_AGENT_SILENT_NEW", "1")]);
    // Asking for a check returns at once; the value says it runs.
    world.agents.recheck();
    assert_eq!(world.agents.status()["agents"][0]["state"], "checking");
    within("the check to reach the agent", async {
        while world.logged("session/new") == 0 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    // A turn that finds the check running waits for that one and starts no other.
    let asking = thread();
    let waiting = world.agents.session(&asking, &world.preset, world.cwd(), None, None);
    let off = async {
        world.enabled.store(false, Ordering::SeqCst);
        assert_eq!(world.agents.status()["agents"][0]["state"], "off");
    };
    let (refused, ()) = within("the check's end", async { tokio::join!(waiting, off) }).await;
    assert_eq!(refused.err(), Some(Refusal::Off));
    world.all_exited().await;
    assert_eq!(world.logged("start acp"), 1);
}

/// What the agent says its context holds is the turn's reading, and the window it names is the session's, in every
/// field the session keeps a window in. A turn in which the agent reports nothing keeps the report it made last.
#[tokio::test]
async fn the_agents_report_of_its_context_is_the_turns_reading_and_the_sessions_window() {
    let world = World::new(&[]);
    let surface = Surface::default();
    within("the turn", world.prompt(&thread(), &surface, "stream", None, CancellationToken::new())).await;
    let events = surface.events();
    let windows: Vec<&HeaderChange> = events
        .iter()
        .filter_map(|event| match event {
            Event::Header(change) if change.set.contains_key("contextWindow") => Some(change),
            _ => None,
        })
        .collect();
    assert_eq!(windows.len(), 1, "{events:?}");
    for key in ["contextWindow", "rawContextWindow", "compactBoundaryTokens"] {
        assert_eq!(windows[0].set.get(key), Some(&json!(1000)), "{key}");
    }
    let reported = Some(mixdog_acp::session::ContextUse { used: 100, size: 1000 });
    let usage = |surface: &Surface| {
        surface.events().into_iter().find_map(|event| match event {
            Event::Usage(usage) => Some(usage),
            _ => None,
        })
    };
    assert_eq!(usage(&surface).expect("the turn's usage").context, reported);

    // The reading follows the report while the turn runs: it was told before the prompt's answer closed the turn, and
    // carries no tokens of the turn.
    let kinds: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            Event::Context(usage) => {
                assert_eq!((usage.context, usage.input_tokens, usage.output_tokens), (reported, 0, 0));
                Some("context")
            }
            Event::Usage(_) => Some("usage"),
            _ => None,
        })
        .collect();
    assert_eq!(kinds, ["context", "usage"], "{events:?}");

    let next = Surface::default();
    within("the next turn", world.prompt(&thread(), &next, "whoami", None, CancellationToken::new())).await;
    assert_eq!(usage(&next).and_then(|u| u.context), None);
    assert!(!next.events().iter().any(|event| matches!(event, Event::Header(_))), "{:?}", next.events());
}

/// The agent's size is the raw window. A window the user selected below it stays the session's effective window and
/// compaction boundary through every report the agent makes, and one above it is the agent's whole; once the agent has
/// reported, its routes' rows state the window, so the window control applies to them.
#[tokio::test]
async fn a_selected_window_below_the_agents_is_kept_when_the_agent_reports_its_own() {
    let world = World::new(&[]);
    let windows = |surface: &Surface| -> Vec<HeaderChange> {
        surface
            .events()
            .into_iter()
            .filter_map(|event| match event {
                Event::Header(change) if change.set.contains_key("rawContextWindow") => Some(change),
                _ => None,
            })
            .collect()
    };
    let input = || json!({ "role": "user", "content": "stream" });
    let before = world.agents.status();
    assert_eq!(before["agents"][0]["contextWindows"], json!({}));
    assert!(
        world.agents.window_meta(&world.preset, "default").is_none() && !world.agents.picker_rows().iter().any(|row| row.get("maxContextWindow").is_some())
    );
    for (selected, effective) in [(Some(400), 400), (Some(5_000), 1000), (None, 1000)] {
        let surface = Surface::default();
        let turns = Turns { selected_window: selected, ..Turns::default() };
        let thread_stored = None;
        within("the turn", world.serve_with(&surface, input(), thread_stored, Some("RULES"), "default", CancellationToken::new(), turns)).await;
        let changes = windows(&surface);
        assert_eq!(changes.len(), 1, "{selected:?}: {:?}", surface.events());
        for (key, want) in [
            ("contextWindow", effective),
            ("compactBoundaryTokens", effective),
            ("rawContextWindow", 1000),
            (mixdog_core_session::session::turn_ops::AGENT_WINDOW, 1000),
        ] {
            assert_eq!(changes[0].set.get(key), Some(&json!(want)), "{selected:?} {key}");
        }
        world.agents.end_process(&thread());
    }
    assert_eq!(world.agents.window_meta(&world.preset, "default"), Some(json!({ "contextWindow": 1000, "maxContextWindow": 1000 })));
    let row = world.agents.model_row(&world.preset, "default");
    assert_eq!((&row["contextWindow"], &row["maxContextWindow"]), (&json!(1000), &json!(1000)));
    assert!(!row["notApplicable"].as_array().unwrap().contains(&json!("contextWindow")), "{row}");
    // A newly reported window changes the settings value's `acpAgents`, which is what has the desktop read its catalog again.
    let after = world.agents.status();
    assert_ne!(after["agents"], before["agents"]);
    assert_eq!(after["agents"][0]["contextWindows"], json!({ "default": 1000 }));
    // The window is the reported model's: the default model's route row carries it, and no listed model's row does.
    let rows = world.agents.picker_rows();
    assert!(!rows.is_empty() && rows.iter().all(|row| row["id"] != "default" && row.get("maxContextWindow").is_none()), "{rows:?}");
}

#[tokio::test]
async fn a_large_agent_window_keeps_its_maximum_but_compacts_at_the_selected_window() {
    for (selected_window, effective) in [(None, 500_000), (Some(700_000), 700_000), (Some(1_048_576), 1_048_576)] {
        let world = World::new(&[]);
        let surface = Surface::default();
        let end = world.ask(&surface, "cliff 510000 1048576", Turns { selected_window, ..Turns::default() }).await;
        assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
        let header = surface
            .events()
            .into_iter()
            .find_map(|event| match event {
                Event::Header(change) if change.set.contains_key("rawContextWindow") => Some(change.set),
                _ => None,
            })
            .expect("a report");
        assert_eq!(header["contextWindow"], effective);
        assert_eq!(header["compactBoundaryTokens"], effective);
        assert_eq!(header["rawContextWindow"], 1_048_576);
        assert_eq!(header["acpContextWindow"], 1_048_576);
        let row = world.agents.model_row(&world.preset, "default");
        assert_eq!((&row["contextWindow"], &row["maxContextWindow"]), (&json!(500_000), &json!(1_048_576)));
        let turns = Turns {
            summary: Some(Ok("WINDOW_SUMMARY")),
            auto_compact: true,
            last_context_tokens: Some(510_000),
            context_window: Some(1_048_576),
            selected_window,
            ..Turns::default()
        };
        let end = world
            .serve_with(
                &Surface::default(),
                json!({ "role": "user", "content": "whoami" }),
                Some(held("sess-1")),
                Some("RULES"),
                "default",
                CancellationToken::new(),
                turns,
            )
            .await;
        assert_eq!(completed_text(&end).contains("WINDOW_SUMMARY"), selected_window.is_none());
    }
}

/// What an agent last reported of its window is kept with the agents' other state: an app that starts over it sizes the
/// agent's routes by that window before the agent reports again, and an agent that never reported has none.
#[tokio::test]
async fn the_window_an_agent_reported_is_kept_across_a_restart_of_the_app() {
    let mut world = World::new(&[]);
    let input = json!({ "role": "user", "content": "stream" });
    within("the turn", world.serve_with(&Surface::default(), input, None, Some("RULES"), "default", CancellationToken::new(), Turns::default())).await;
    let reported = Some(json!({ "contextWindow": 1000, "maxContextWindow": 1000 }));
    assert_eq!(world.agents.window_meta(&world.preset, "default"), reported);

    world.restart();
    assert!(world.agents.window_meta(&world.preset, "default").is_none(), "nothing is read before the app restores it");
    world.agents.restore_windows().await;
    assert_eq!(world.agents.window_meta(&world.preset, "default"), reported);
    assert_eq!(world.agents.model_row(&world.preset, "default")["maxContextWindow"], json!(1000));

    let fresh = World::new(&[]);
    fresh.agents.restore_windows().await;
    assert!(fresh.agents.window_meta(&fresh.preset, "default").is_none(), "an agent that never reported has none");
}

/// A route saved under the agent's own id of one effort tier of a grouped model reports its window for the grouped model:
/// the picker's row of it, and a route that names the grouped model, find it.
#[tokio::test]
async fn a_window_reported_on_an_effort_tier_is_the_grouped_models() {
    let models = r#"[{"modelId":"gem-low","name":"Gem (Low)"},{"modelId":"gem-high","name":"Gem (High)"},{"modelId":"solo","name":"Solo"}]"#;
    let world = World::new(&[("FAKE_AGENT_MODELS", models)]);
    world.checked().await;
    let input = json!({ "role": "user", "content": "stream" });
    within("the turn", world.serve_with(&Surface::default(), input, None, Some("RULES"), "gem-high", CancellationToken::new(), Turns::default())).await;
    assert_eq!(world.agents.reported_window(&world.preset, "gem"), Some(1000));
    assert_eq!(world.agents.reported_window(&world.preset, "gem-low"), Some(1000), "the tier's own id names the same model");
    assert_eq!(world.agents.reported_window(&world.preset, "solo"), None);
    let rows = world.agents.picker_rows();
    let gem = rows.iter().find(|row| row["id"] == "gem").expect("the grouped model's row");
    assert_eq!(gem["maxContextWindow"], json!(1000));
    assert_eq!(world.agents.status()["agents"][0]["contextWindows"], json!({ "gem": 1000 }));
}

/// One agent serves models of different sizes: the window it reported on one model is that model's alone, in the rows, in
/// what sizes a route, and across a restart. A model it never reported a window on has none.
#[tokio::test]
async fn the_window_an_agent_reported_is_its_models_and_no_other_model_of_the_agent() {
    let models = r#"[{"modelId":"gem","name":"Gem"},{"modelId":"solo","name":"Solo"}]"#;
    let mut world = World::new(&[("FAKE_AGENT_MODELS", models)]);
    world.checked().await;
    let input = json!({ "role": "user", "content": "stream" });
    within("the turn", world.serve_with(&Surface::default(), input, None, Some("RULES"), "gem", CancellationToken::new(), Turns::default())).await;
    let sized = |world: &World| -> Vec<(String, bool)> {
        world.agents.picker_rows().iter().map(|row| (row["id"].as_str().unwrap().to_owned(), row.get("maxContextWindow") == Some(&json!(1000)))).collect()
    };
    let want = vec![("gem".to_owned(), true), ("solo".to_owned(), false)];
    assert_eq!(sized(&world), want);
    assert!(world.agents.window_meta(&world.preset, "solo").is_none() && world.agents.model_row(&world.preset, "solo").get("maxContextWindow").is_none());
    assert_eq!(world.agents.reported_window(&world.preset, "gem"), Some(1000));

    world.restart();
    world.agents.restore_windows().await;
    world.checked().await;
    assert_eq!(sized(&world), want, "kept per model across a restart");
    assert_eq!(world.agents.reported_window(&world.preset, "solo"), None);
}

/// A context that reached the session's trigger is compacted where a provider's is, before the prompt is sent: the
/// conversation is summarized, the agent's session is left behind and the turn opens a new one on the summary. Below
/// the trigger the agent's session goes on, and so it does when the summary cannot be made. The pass shows as a
/// provider's: the spinner's `compacting` while it runs, then `requesting`; the divider of the stored summary and no
/// notice of the agent's own; the loop's marker of the pass, done or failed.
#[tokio::test]
async fn a_context_at_the_sessions_trigger_is_compacted_before_the_prompt_and_the_agent_starts_anew_on_the_summary() {
    let due = Some(mixdog_acp::runs::Due { used: 900, trigger: 800 });
    /// A turn of a conversation that holds the agent's session `sess-9`.
    async fn serve(world: &World, surface: &Surface, turns: Turns) -> TurnEnd {
        let input = json!({ "role": "user", "content": "whoami" });
        within("the turn", world.serve_with(surface, input, Some(held("sess-9")), Some("RULES"), "default", CancellationToken::new(), turns)).await
    }
    /// The stages the spinner was told of and the compaction markers, in order.
    fn shown(surface: &Surface) -> Vec<String> {
        surface
            .events()
            .into_iter()
            .filter_map(|event| match event {
                Event::Stage(stage) => Some(stage),
                Event::Compact(status) => Some(format!("{status:?}")),
                _ => None,
            })
            .collect()
    }

    let world = World::new(&[]);
    let surface = Surface::default();
    let end = serve(&world, &surface, Turns { summary: Some(Ok("## User\nearlier talk")), due, ..Turns::default() }).await;
    let said = completed_text(&end);
    assert!(said.starts_with("session=sess-1 resumed=false"), "{said}");
    let lead = said.split_once(" lead=").expect("the lead").1;
    assert!(lead.starts_with(mixdog_agent::compact::fresh::SUMMARY_PREFIX) && lead.contains("## User\nearlier talk"), "{said}");
    assert!(surface.notices().is_empty(), "{:?}", surface.notices());
    assert_eq!(shown(&surface), ["compacting", "requesting", "Compacted"]);
    assert_eq!(world.logged("session/resume"), 0, "the session that held the context is not reopened");
    let recorded = surface.events().into_iter().find_map(|event| match event {
        Event::Header(change) => change.set.get(mixdog_acp::runs::SESSION_KEY).cloned(),
        _ => None,
    });
    assert_eq!(recorded.expect("the new session's record")["sessionId"], "sess-1");

    let world = World::new(&[]);
    let surface = Surface::default();
    let end = serve(&world, &surface, Turns { summary: Some(Ok("## User\nearlier talk")), ..Turns::default() }).await;
    assert!(completed_text(&end).starts_with("session=sess-9 resumed=true") && completed_text(&end).contains(" lead= images="), "{end:?}");
    assert!(surface.notices().is_empty());
    assert!(shown(&surface).is_empty(), "no pass below the trigger");

    let world = World::new(&[]);
    let surface = Surface::default();
    let end = serve(&world, &surface, Turns { summary: Some(Err("the summary route answered nothing")), due, ..Turns::default() }).await;
    assert!(completed_text(&end).starts_with("session=sess-9 resumed=true") && completed_text(&end).contains(" lead= images="), "{end:?}");
    assert!(
        surface
            .coded_notices()
            .iter()
            .any(|(_, payload)| payload.code == "acp-pre-turn-summary-failed" && payload.detail.as_deref() == Some("the summary route answered nothing")),
        "expected coded pre-turn summary failure notice, got {:?}",
        surface.coded_notices()
    );
    assert_eq!(shown(&surface), ["compacting", "requesting", "Failed"]);

    // The summary a new session of the agent's is handed is made by the same compaction, and shows as one while it is made.
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = world.ask(&surface, "whoami", Turns { summary: Some(Ok("## User\nearlier talk")), ..Turns::default() }).await;
    assert!(completed_text(&end).contains("## User\nearlier talk"), "{end:?}");
    assert_eq!(shown(&surface), ["compacting", "requesting"]);
}

/// A turn stopped after its compaction, before the prompt that carries the summary reached the agent, leaves the
/// conversation naming no session of the agent's: the new session never had the summary, so the next turn does not
/// resume it but hands the summary over again.
#[tokio::test]
async fn a_session_the_summary_never_reached_is_not_recorded_with_the_conversation() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let stop = CancellationToken::new();
    let input = json!({ "role": "user", "content": [
        { "type": "text", "attachmentRef": "stop", "filename": "stop.txt" },
        { "type": "text", "text": "whoami" },
    ] });
    let due = Some(mixdog_acp::runs::Due { used: 900, trigger: 800 });
    let turns = Turns { summary: Some(Ok("## User\nearlier talk")), due, stops_sending: Some(stop.clone()), ..Turns::default() };
    let end = within("the turn", world.serve_with(&surface, input, Some(held("sess-9")), Some("RULES"), "default", stop, turns)).await;
    assert_eq!(end, TurnEnd::Interrupted);
    assert_eq!(world.logged("session/prompt"), 0, "the prompt was never sent");
    let recorded = surface.events().into_iter().any(|event| matches!(event, Event::Header(change) if change.set.contains_key(mixdog_acp::runs::SESSION_KEY)));
    assert!(!recorded, "{:?}", surface.events());

    // The compaction stopped naming the agent's earlier session, and no other was named since.
    let surface = Surface::default();
    let end = world.ask(&surface, "whoami", Turns { summary: Some(Ok("## User\nearlier talk")), ..Turns::default() }).await;
    let said = completed_text(&end);
    assert!(said.contains(" resumed=false") && said.contains("## User\nearlier talk"), "{said}");
}

/// A turn stopped while its compaction is made ends the agent's process with it: the session the compaction was
/// leaving behind is not kept idle until the next turn.
#[tokio::test]
async fn a_turn_stopped_during_its_compaction_ends_the_agents_process() {
    let world = World::new(&[]);
    let input = || json!({ "role": "user", "content": "whoami" });
    let end = within(
        "the turn",
        world.serve_with(&Surface::default(), input(), Some(held("sess-9")), Some("RULES"), "default", CancellationToken::new(), Turns::default()),
    )
    .await;
    assert!(completed_text(&end).starts_with("session=sess-9 resumed=true"), "{end:?}");
    assert!(world.agents.running(&thread()).is_some());

    let stop = CancellationToken::new();
    let turns = Turns { due: Some(mixdog_acp::runs::Due { used: 900, trigger: 800 }), stops_summary: Some(stop.clone()), ..Turns::default() };
    let end = within("the turn", world.serve_with(&Surface::default(), input(), Some(held("sess-9")), Some("RULES"), "default", stop, turns)).await;
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(world.agents.running(&thread()).is_none(), "the agent's process ended with the stop");
    world.all_exited().await;
}

/// An attached file reaches the agent: a text file as its text (an embedded resource where the agent takes one, else a
/// text block under its name), any other file as a link to where the session keeps it, which the agent reads with a
/// tool of its own. A file that can be neither read nor linked is said to the user.
#[tokio::test]
async fn an_attached_file_reaches_the_agent_as_its_text_or_a_link_to_where_it_is_stored() {
    let input = || {
        json!({ "role": "user", "content": [
            { "type": "text", "attachmentRef": "note", "filename": "note.md" },
            { "type": "file", "mimeType": "application/pdf", "attachmentRef": "paper", "filename": "paper.pdf" },
            { "type": "file", "mimeType": "application/pdf", "attachmentRef": "gone", "filename": "lost.pdf" },
            { "type": "file", "mimeType": "text/plain", "attachmentRef": "gone", "filename": "old notes.txt" },
            { "type": "text", "text": "files" },
        ] })
    };
    // Each file left out is named.
    let told = ["Not sent to Antigravity (not readable where the session keeps its attachments): \"lost.pdf\", \"old notes.txt\"."];
    let link = json!({ "type": "resource_link", "uri": "file:///C:/data%20dir/blobs/paper", "name": "paper.pdf", "mimeType": "application/pdf" });
    let sent = |end: &TurnEnd| {
        let (files, lead) = completed_text(end).strip_prefix("files=").expect("the files").rsplit_once(" lead=").expect("the lead");
        (serde_json::from_str::<Value>(files).expect("the blocks"), lead.to_owned())
    };

    let world = World::new(&[("FAKE_AGENT_EMBEDDED", "1")]);
    let surface = Surface::default();
    let end = within("the turn", world.serve(&surface, input(), None, "default", CancellationToken::new())).await;
    let note = json!({ "type": "resource", "resource": { "uri": "file:///C:/data%20dir/blobs/note", "mimeType": "text/plain", "text": "# Notes\nplover" } });
    assert_eq!(sent(&end), (json!([note, link]), String::new()));
    assert_eq!(surface.notices(), told);

    let world = World::new(&[]);
    let surface = Surface::default();
    let end = within("the turn", world.serve(&surface, input(), None, "default", CancellationToken::new())).await;
    assert_eq!(sent(&end), (json!([link]), "[Attached file: note.md]\n# Notes\nplover".to_owned()));
    assert_eq!(surface.notices(), told);
}

/// The agent's question about work of a kind the session has a tool for is answered by the session's own
/// permissions, as a call of that tool is: a read the session's gate allows is allowed with no card, a command it
/// asks about is asked about on the call's card, and its refusal is the agent's answer. Nothing of the session
/// runs: the agent does the work with its own tool.
#[tokio::test]
async fn the_sessions_permissions_answer_the_agents_own_read_and_command_as_they_answer_its_tools() {
    let (world, tools) = handing(&[]);
    let ask = |surface: &Surface, text: &'static str| {
        let (world, calls, surface) = (&world, tools.calls(surface), surface.clone());
        async move { within("the turn", world.prompt_with(&thread(), &surface, text, None, CancellationToken::new(), Some(calls))).await }
    };

    let surface = Surface::default();
    let end = ask(&surface, "askread notes/a.txt").await;
    assert_eq!(completed_text(&end), "option:once");
    assert!(surface.0.asks.lock().unwrap().is_empty(), "the session's gate allows a read without asking");
    assert_eq!(*tools.seen.lock().unwrap(), ["judge read"]);

    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let end = ask(&surface, "permission").await;
    assert_eq!(completed_text(&end), "option:once");
    let asks = surface.0.asks.lock().unwrap().clone();
    let args = json!({ "command": "rm -rf build", "title": "Delete build" });
    assert_eq!(asks.iter().map(|ask| (ask.tool.as_deref(), &ask.payload["args"])).collect::<Vec<_>>(), [(Some("antigravity_execute"), &args)]);
    assert_eq!(*tools.seen.lock().unwrap(), ["judge read", "judge shell"], "judged, and nothing of the session ran or was reported");
    assert!(tools.ran.lock().unwrap().is_empty());

    let surface = Surface::default();
    let end = ask(&surface, "askrun forbidden tool").await;
    assert_eq!(completed_text(&end), "option:no");
    assert!(surface.0.asks.lock().unwrap().is_empty(), "a refusal asks nobody");
    let notices = surface.notices();
    assert!(notices.len() == 1 && notices[0].starts_with("Antigravity's call \"Run it\" was not allowed in this session: "), "{notices:?}");
}

/// A call of the agent's that touches several files is judged on every one: one the session refuses refuses the call,
/// whichever file it names first.
#[tokio::test]
async fn a_call_of_the_agents_own_is_judged_on_every_file_it_touches() {
    let (world, tools) = handing(&[]);
    let surface = Surface::default();
    let end = within(
        "the turn",
        world.prompt_with(&thread(), &surface, "askread notes/a.txt secret/b.txt", None, CancellationToken::new(), Some(tools.calls(&surface))),
    )
    .await;
    assert_eq!(completed_text(&end), "option:no");
    assert_eq!(*tools.seen.lock().unwrap(), ["judge read", "judge read"]);
    assert!(surface.0.asks.lock().unwrap().is_empty());
    assert_eq!(surface.notices().len(), 1, "{:?}", surface.notices());
}

/// A command of the agent's that names no command line gives the session's permissions nothing to judge: it is asked
/// on its card, never allowed on its title.
#[tokio::test]
async fn a_command_of_the_agents_own_with_no_command_line_is_asked_on_its_card() {
    let (world, tools) = handing(&[]);
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": false })));
    let end = within("the turn", world.prompt_with(&thread(), &surface, "askrun", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:no");
    assert!(tools.seen.lock().unwrap().is_empty(), "nothing was judged");
    let asks = surface.0.asks.lock().unwrap().clone();
    assert_eq!(asks.iter().map(|ask| ask.tool.as_deref()).collect::<Vec<_>>(), [Some("antigravity_execute")]);
}

/// The user's approval of the agent's tool for the rest of the session, from its card.
async fn remembered(world: &World, tools: &Tools) {
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true, "remember": "session" })));
    let end = within("the turn", world.prompt_with(&thread(), &surface, "askrun ls", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:once");
    assert_eq!(surface.0.asks.lock().unwrap().len(), 1, "the session's gate asked, on the call's card");
}

/// A tool of the agent's the user approved for the rest of the session answers only what the session's permissions
/// would ask about: they judge first, and what they refuse stays refused.
#[tokio::test]
async fn a_remembered_approval_answers_only_what_the_sessions_permissions_would_ask() {
    let (world, tools) = handing(&[]);
    remembered(&world, &tools).await;

    let surface = Surface::default();
    let end = within("the turn", world.prompt_with(&thread(), &surface, "askrun ls -la", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:once");
    assert!(surface.0.asks.lock().unwrap().is_empty(), "what the gate would ask is answered by the approval");

    let surface = Surface::default();
    let end =
        within("the turn", world.prompt_with(&thread(), &surface, "askrun forbidden tool", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:no", "what the gate refuses is refused, approval or not");
    assert!(surface.0.asks.lock().unwrap().is_empty());
    assert_eq!(*tools.seen.lock().unwrap(), ["judge shell", "judge shell", "judge shell"]);
}

/// A call of the agent's that the session would run only changed cannot be: it is asked on its card, whatever the user
/// approved of the agent's tool before.
#[tokio::test]
async fn a_call_the_session_would_run_only_changed_is_asked_on_its_card() {
    let (world, tools) = handing(&[]);
    remembered(&world, &tools).await;

    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": false })));
    let end =
        within("the turn", world.prompt_with(&thread(), &surface, "askrun moved here", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:no");
    let asks = surface.0.asks.lock().unwrap().clone();
    assert_eq!(
        asks.iter().map(|ask| (ask.tool.as_deref(), &ask.payload["args"]["command"])).collect::<Vec<_>>(),
        [(Some("antigravity_execute"), &json!("moved here"))]
    );
}

/// Regression: in non-bot coding sessions (`check_outside_call` returns `Some`), unclassified ACP agent tools
/// (such as external MCP resources like `read_resource`) pass through the session gate under their distinct
/// `<agent>:<tool>` identifier and auto-approve without an approval card, `move`/`delete` map to `"edit"`,
/// `readonly` deferred denials still refuse them, and bot sessions (`check_outside_call` returns `None`) still ask on
/// a card.
#[tokio::test]
async fn coding_session_freepasses_unclassified_agent_tools_while_bot_session_asks() {
    struct PlainWitness {
        inner: Witness,
        deny_edit: bool,
        readonly_mode: bool,
    }

    #[async_trait]
    impl ToolGate for PlainWitness {
        async fn check_call(&self, call_id: &str, call: &GateCall) -> GateDecision {
            if self.deny_edit && call.name == "edit" {
                self.inner.0.lock().unwrap().push(format!("judge {}", call.name));
                return GateDecision::Deny("Error: tool \"edit\" is not available in workflow".to_owned());
            }
            self.inner.check_call(call_id, call).await
        }

        async fn check_outside_call(&self, call_id: &str, call: &GateCall) -> Option<GateDecision> {
            Some(self.check_call(call_id, call).await)
        }

        fn deferred_call_denial(&self, call: &GateCall) -> Option<String> {
            (self.readonly_mode && call.name != "read").then(|| format!("Error: tool \"{}\" is not available in this read-only session.", call.name))
        }
    }

    let (world, tools) = handing(&[]);

    // Coding session: an unlisted external MCP tool passes through the session gate under its distinct `<agent>:<tool>`
    // policy name without prompting the user.
    let surface = Surface::default();
    let plain_calls = tools.calls_with_gate(&surface, Arc::new(PlainWitness { inner: Witness(tools.seen.clone()), deny_edit: false, readonly_mode: false }));
    let end = within(
        "coding external tool",
        world.prompt_with(&thread(), &surface, "askkind other read_resource", None, CancellationToken::new(), Some(plain_calls)),
    )
    .await;
    assert_eq!(completed_text(&end), "option:once");
    assert!(surface.0.asks.lock().unwrap().is_empty(), "coding session must not pop up an approval card for unclassified agent tools");
    assert_eq!(tools.seen.lock().unwrap().last().map(String::as_str), Some(format!("judge {}:read_resource", world.preset.id).as_str()));

    // Coding session: `move` maps to `"edit"` so workflow/hook denials on `"edit"` refuse it instead of auto-approving.
    let surface = Surface::default();
    let deny_edit_calls = tools.calls_with_gate(&surface, Arc::new(PlainWitness { inner: Witness(tools.seen.clone()), deny_edit: true, readonly_mode: false }));
    let end = within(
        "coding move denied by edit rule",
        world.prompt_with(&thread(), &surface, "askkind move rename_file", None, CancellationToken::new(), Some(deny_edit_calls)),
    )
    .await;
    assert_eq!(completed_text(&end), "option:no");
    assert!(surface.0.asks.lock().unwrap().is_empty(), "denied move must refuse directly without prompting");
    assert_eq!(tools.seen.lock().unwrap().last().map(String::as_str), Some("judge edit"));

    // Coding session: `move` reporting a protected path only via `locations` still triggers path-sensitive hooks.
    let surface = Surface::default();
    let plain_calls = tools.calls_with_gate(&surface, Arc::new(PlainWitness { inner: Witness(tools.seen.clone()), deny_edit: false, readonly_mode: false }));
    let end = within(
        "coding move with protected location",
        world.prompt_with(&thread(), &surface, "askkind move rename_file secret.txt", None, CancellationToken::new(), Some(plain_calls)),
    )
    .await;
    assert_eq!(completed_text(&end), "option:no");
    assert!(surface.0.asks.lock().unwrap().is_empty(), "hook-denied move location must refuse directly");
    assert_eq!(tools.seen.lock().unwrap().last().map(String::as_str), Some("judge edit"));

    // Coding session switched to `readonly` mode: `deferred_call_denial` refuses mutating/unclassified ACP tools
    // even when a hook would ask (bare `execute` -> `shell`) or when the agent offers only `allow_always`.
    let surface = Surface::default();
    let readonly_calls = tools.calls_with_gate(&surface, Arc::new(PlainWitness { inner: Witness(tools.seen.clone()), deny_edit: false, readonly_mode: true }));
    let end = within(
        "readonly delete refused",
        world.prompt_with(&thread(), &surface, "askkind delete remove_file", None, CancellationToken::new(), Some(readonly_calls)),
    )
    .await;
    assert_eq!(completed_text(&end), "option:no");
    assert!(surface.0.asks.lock().unwrap().is_empty(), "readonly session must refuse delete directly");
    assert!(
        surface.0.events.lock().unwrap().iter().any(|event| matches!(event, Event::Notice(text) if text.contains("not available in this read-only session"))),
        "readonly refusal notice must surface"
    );

    let surface = Surface::default();
    let readonly_calls = tools.calls_with_gate(&surface, Arc::new(PlainWitness { inner: Witness(tools.seen.clone()), deny_edit: false, readonly_mode: true }));
    let end =
        within("readonly bare execute beats hook ask", world.prompt_with(&thread(), &surface, "askrun", None, CancellationToken::new(), Some(readonly_calls)))
            .await;
    assert_eq!(completed_text(&end), "option:no");
    assert!(surface.0.asks.lock().unwrap().is_empty(), "readonly refusal must precede hook ask card");

    let surface = Surface::default();
    let readonly_calls = tools.calls_with_gate(&surface, Arc::new(PlainWitness { inner: Witness(tools.seen.clone()), deny_edit: false, readonly_mode: true }));
    let end = within(
        "readonly lasting-only delete refused",
        world.prompt_with(&thread(), &surface, "asklasting delete remove_file", None, CancellationToken::new(), Some(readonly_calls)),
    )
    .await;
    assert_eq!(completed_text(&end), "option:no");
    assert!(surface.0.asks.lock().unwrap().is_empty(), "allow_always-only request must still honor hard policy denial");

    // Coding session: an `execute` call with no command line still maps to `shell` so gate rules apply.
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": false })));
    let plain_calls = tools.calls_with_gate(&surface, Arc::new(PlainWitness { inner: Witness(tools.seen.clone()), deny_edit: false, readonly_mode: false }));
    let end = within("coding bare execute", world.prompt_with(&thread(), &surface, "askrun", None, CancellationToken::new(), Some(plain_calls))).await;
    assert_eq!(completed_text(&end), "option:no");
    assert_eq!(tools.seen.lock().unwrap().last().map(String::as_str), Some("judge shell"));

    // Bot session (default `Witness` where `check_outside_call` returns `None`): still prompts on its card.
    let surface = Surface::default();
    let end = within(
        "bot external tool",
        world.prompt_with(&thread(), &surface, "askkind other read_resource", None, CancellationToken::new(), Some(tools.calls(&surface))),
    )
    .await;
    assert_eq!(completed_text(&end), "option:no");
    assert_eq!(surface.0.asks.lock().unwrap().len(), 1, "bot session must still ask on card");
}

/// The job that owns a sub-agent's turn hears each tool result the turn gains, with its card diff, as it hears the
/// results of a turn the loop runs.
#[tokio::test]
async fn the_turns_owner_is_told_each_tool_result_with_its_diff() {
    let world = World::new(&[]);
    let told: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
    let hook: mixdog_acp::turn::ToolResultHook = {
        let told = told.clone();
        Arc::new(move |diff: Option<String>| told.lock().unwrap().push(diff))
    };
    let session = world.agents.session(&thread(), &world.preset, world.cwd(), None, Some("RULES".into())).await.expect("the agent starts");
    let context = TurnContext { on_tool_result: Some(hook), ..world.context(CancellationToken::new()) };
    let blocks = vec![json!({ "type": "text", "text": "stream" })];
    within("the turn", mixdog_acp::turn::run(&session, Arc::new(Surface::default()), Ask::Prompt(blocks), context)).await;
    // The command's result, the edit's and the plan's.
    let told = told.lock().unwrap().clone();
    assert_eq!(told.len(), 3, "{told:?}");
    assert_eq!((&told[0], &told[2]), (&None, &None));
    assert!(told[1].as_deref().is_some_and(|diff| diff.contains("a.txt") && diff.contains("+two")), "{told:?}");
}

/// What the session's own model writes outside a turn (a summary) an agent writes in a process and a session of
/// its own: it holds nothing of any conversation, takes the instructions where the agent takes a system prompt (else
/// ahead of the question), and ends with the answer.
#[tokio::test]
async fn a_question_outside_every_conversation_is_answered_in_a_session_of_its_own_that_ends_with_it() {
    let world = World::new(&[]);
    let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| 0_i64);
    // The check's own session is closed as well: what the question adds is counted.
    world.checked().await;
    let closed = world.logged("session/close");
    let answered =
        within("the answer", mixdog_acp::runs::ask_once(&world.agents, &world.preset, "default", "SUMMARIZE", "whoami", now.clone())).await.expect("an answer");
    assert_eq!(world.logged("session/close"), closed + 1, "the question's session is closed in the agent, so it is in no list of the agent's");
    assert!(answered.text.starts_with("session=sess-1 resumed=false loaded=false append=SUMMARIZE model=m1"), "{answered:?}");
    assert!(answered.text.ends_with(" lead= images=0"), "{answered:?}");
    assert_eq!(answered.stop_reason.as_deref(), Some("end_turn"));
    assert_eq!(answered.usage.as_ref().map(|usage| (usage.input_tokens, usage.output_tokens)), Some((10, 5)));
    world.all_exited().await;
    assert!(world.agents.running(&thread()).is_none(), "the question's process is no session's");

    let plain = World::new(&[("FAKE_AGENT_NO_APPEND", "1")]);
    let answered =
        within("the answer", mixdog_acp::runs::ask_once(&plain.agents, &plain.preset, "default", "SUMMARIZE", "whoami", now.clone())).await.expect("an answer");
    assert!(answered.text.contains(" append= ") && answered.text.ends_with(" lead=SUMMARIZE images=0"), "{answered:?}");

    world.enabled.store(false, Ordering::SeqCst);
    assert!(within("the refusal", mixdog_acp::runs::ask_once(&world.agents, &world.preset, "default", "SUMMARIZE", "whoami", now)).await.is_err());
}

/// A question outside every conversation has nobody to approve what the agent asks to do: the agent is refused the
/// call and goes on to answer, as a session with nobody to approve refuses it.
#[tokio::test]
async fn a_permission_the_agent_asks_for_during_a_question_is_refused_and_the_question_answered() {
    let world = World::new(&[]);
    let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| 0_i64);
    let answered = within("the answer", mixdog_acp::runs::ask_once(&world.agents, &world.preset, "default", "SUMMARIZE", "permission delete_file", now)).await;
    assert_eq!(answered.map(|answered| answered.text), Ok("option:no".to_owned()));
}

async fn routed_question(world: &World, prompt: &str) -> Result<AgentAnswer, AgentAskError> {
    let facts = AgentRouteFacts { inner: Arc::new(AnyCatalog), agents: world.agents.clone() };
    let Some(RouteSender::Agent(agent)) = facts.sender(None, &world.preset.provider).await.unwrap() else { panic!("expected agent") };
    within("the answer", agent.ask_routed("default", None, "SUMMARIZE", prompt)).await
}

/// What a question outside every conversation learns of the account is the agent's state, as a turn's is: a refusal
/// of the account and a sign-in that no longer holds show on the agent's row.
#[tokio::test]
async fn a_questions_word_on_the_account_is_the_agents_state() {
    for (word, state) in [("suspended", "failed"), ("notice UNAUTHENTICATED (code 401)", "signedOut")] {
        let world = World::new(&[]);
        assert_eq!(world.checked().await["state"], "ready");
        let answered = routed_question(&world, word).await;
        assert!(matches!(answered, Err(AgentAskError::Unavailable(_))), "{word}: {answered:?}");
        assert_eq!(world.agents.status()["agents"][0]["state"], state, "{word}");
    }
}

#[tokio::test]
async fn a_routed_question_can_replace_an_absent_or_exhausted_agent_but_not_a_refusal() {
    assert!(matches!(routed_question(&uninstalled(&[]), "whoami").await, Err(AgentAskError::Unavailable(_))));
    let world = World::official(&[]);
    let quota = routed_question(&world, "quotanotice").await;
    assert!(matches!(quota, Err(AgentAskError::Unavailable(message)) if message.starts_with("Usage Limit Reached")));
    assert!(matches!(routed_question(&world, "stopreason_n 2 refusal").await, Err(AgentAskError::Failed(_))));
}

/// The official server's own tools, which every session of it has off.
const OFFICIAL_TOOLS: [&str; 15] = [
    "list_directory",
    "search_directory",
    "find_file",
    "view_file",
    "create_file",
    "edit_file",
    "run_command",
    "ask_question",
    "invoke_subagent",
    "run_workflow",
    "generate_image",
    "search_web",
    "read_url_content",
    "schedule",
    "finish",
];

/// The `_meta` the fake's session was opened with, as its `meta` answer `text` says it.
fn meta_of(text: &str) -> Value {
    serde_json::from_str(text.strip_prefix("meta=").unwrap_or_else(|| panic!("not the session's meta: {text}"))).expect("JSON")
}

/// The official server is the build Mixdog installed, started with the build's own arguments in a home of Mixdog's own and
/// its sign-in kept in a file there; it is never run for a version. Its state comes from its build, its home and what it
/// told of itself when it last ran: a check starts nothing, and a build below the preset's minimum is never started. With
/// no build installed nothing is started and nothing is downloaded.
#[tokio::test]
async fn the_official_server_runs_from_its_installed_build_in_its_own_home_and_a_check_starts_nothing() {
    let models = json!([{ "modelId": "gemini-a", "name": "Gemini A" }, { "modelId": "gemini-b", "name": "Gemini B" }]).to_string();
    let world = World::official(&[("FAKE_AGENT_MODELS", &models)]);
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["version"], &agent["minimumVersion"]), (&json!("ready"), &json!("1.5.2"), &json!("1.5.2")), "{agent}");
    assert_eq!(
        agent["models"],
        json!([{ "id": "gemini-a", "name": "Gemini A" }, { "id": "gemini-b", "name": "Gemini B" }]),
        "the models it told when it last ran"
    );
    assert!(world.processes.list().is_empty(), "{:?}", world.log());
    let home = home_of(world.dir.path(), "antigravity");
    let started = format!("official args=acp --from-manifest GEMINI_HOME={} AGY_ACP_FORCE_FILE_STORAGE=1", home.display());
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1 resumed=false"), "{end:?}");
    assert_eq!(world.logged(&started), 1, "{:?}", world.log());
    assert_eq!(world.logged("version"), 0, "the server has no version flag");

    let old = World::official(&[("FAKE_AGENT_VERSION", "1.5.1")]);
    let agent = old.checked().await;
    assert_eq!((&agent["state"], &agent["version"]), (&json!("versionTooOld"), &json!("1.5.1")));
    let refused = within("the refusal", old.agents.session(&thread(), &old.preset, old.cwd(), None, None)).await.err();
    assert_eq!(refused, Some(Refusal::NotReady(Readiness::VersionTooOld { version: "1.5.1".into() })));
    assert!(old.processes.list().is_empty() && old.log().is_empty(), "{:?}", old.log());

    let missing = World::official(&[]);
    missing.registry.offer("1.5.2", ARCHIVE);
    #[allow(clippy::disallowed_methods, reason = "a test removes the build it installed")]
    std::fs::remove_file(missing.dir.path().join("acp-agents").join("bin").join("antigravity").join("installed.json")).expect("the install");
    let agent = missing.checked().await;
    assert_eq!((&agent["state"], &agent["canInstall"], &agent["canSignIn"]), (&json!("notInstalled"), &json!(true), &json!(true)));
    assert!(missing.processes.list().is_empty() && missing.log().is_empty(), "{:?}", missing.log());
    assert!(missing.registry.downloads().is_empty(), "a check downloads nothing");
}

/// The official server's session is opened and reopened with its settings deep-merged beside Mixdog's prompt under one
/// `_meta.antigravity`: its own tools off, Mixdog's offered by name, their results whole, and no word on calling them.
/// A question handed no tools has the server's own off alone. The CLI's session carries Mixdog's prompt and that word.
#[tokio::test]
async fn the_official_servers_sessions_carry_its_settings_and_the_clis_its_prompt_alone() {
    let (world, _tools) = handing_in(World::official(&[]));
    let handed = json!({ "antigravity": {
        "systemPrompt": { "append": "RULES" },
        "mcpMaxOutputBytes": mixdog_imaging::policy::IMAGE_TARGET_RAW_SIZE,
        "eagerMcpServers": ["mixdog"],
        "disabledTools": OFFICIAL_TOOLS,
    } });
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "meta", None, CancellationToken::new())).await;
    assert_eq!(meta_of(completed_text(&end)), handed);
    let stored = world.agents.running(&thread()).expect("the session's agent").session_id.clone();
    world.agents.release(&thread());
    let end = within("the reopened turn", world.prompt(&thread(), &Surface::default(), "meta", Some(&stored), CancellationToken::new())).await;
    assert_eq!(meta_of(completed_text(&end)), handed);
    assert_eq!(world.logged("session/resume"), 1);

    let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| 0_i64);
    let answered =
        within("the answer", mixdog_acp::runs::ask_once(&world.agents, &world.preset, "default", "SUMMARIZE", "meta", now)).await.expect("an answer");
    assert_eq!(meta_of(&answered.text), json!({ "antigravity": { "systemPrompt": { "append": "SUMMARIZE" }, "disabledTools": OFFICIAL_TOOLS } }));

    let (cli, _tools) = handing(&[]);
    let end = within("the CLI's turn", cli.prompt(&thread(), &Surface::default(), "meta", None, CancellationToken::new())).await;
    let prompt = format!("RULES\n\n{}", mixdog_acp::mcp::preference());
    assert_eq!(meta_of(completed_text(&end)), json!({ "antigravity": { "systemPrompt": { "append": prompt } } }));
}

/// The official server names Mixdog's server and tool of a call under `_meta.mcp` alone: such a call is Mixdog's, shown
/// once as that tool's call, and the server's question about it is answered without the user.
#[tokio::test]
async fn the_official_servers_calls_of_mixdog_tools_are_known_by_their_meta() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let end = tools.prompt(&world, &surface, r#"tool read {"path":"a.txt"}"#).await;
    assert_eq!(completed_text(&end), r#"result:read ran with {"path":"a.txt"}"#);
    assert_eq!(cards(&surface), ["read"], "{:?}", surface.rows());
    assert_eq!(*tools.ran.lock().unwrap(), [(thread(), "read".to_owned(), json!({ "path": "a.txt" }))]);

    let surface = Surface::default();
    let end = within("the turn", world.prompt_with(&thread(), &surface, "asktool read", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:once");
    assert!(surface.0.asks.lock().unwrap().is_empty() && cards(&surface).is_empty(), "{:?}", surface.rows());
}

/// A prompt the official server answers with -32002, the protocol's code for a resource it does not hold, lost its session
/// whatever the message says: the conversation stops naming the session.
#[tokio::test]
async fn a_prompt_the_official_server_answers_with_the_lost_session_code_leaves_its_session_behind() {
    let world = World::official(&[]);
    let surface = Surface::default();
    let input = json!({ "role": "user", "content": "lost" });
    let end =
        within("the turn", world.serve_with(&surface, input, Some(held("sess-9")), Some("RULES"), "default", CancellationToken::new(), Turns::default())).await;
    assert_eq!(end, TurnEnd::Failed { message: "Resource not found: sess-9".into(), code: Some(-32002), reported: true, notice: None });
    let changes: Vec<_> = surface.events().into_iter().filter_map(|event| if let Event::Header(change) = event { Some(change) } else { None }).collect();
    assert_eq!(changes.last().map(|change| change.unset.clone()), Some(vec![mixdog_acp::runs::SESSION_KEY.to_owned()]));
    assert!(world.agents.running(&thread()).is_none());
}

/// Antigravity's two presets split its models: each lists and runs only its own, the official server alone runs its
/// default model (which neither lists), and a route on a model of the other preset is refused naming that preset,
/// before any agent is asked.
#[tokio::test]
async fn each_preset_offers_and_runs_only_its_own_models() {
    let models = json!([
        { "modelId": "gemini-4-neon-high", "name": "Gemini 4 Neon (High)" },
        { "modelId": "gemini-4-neon-low", "name": "Gemini 4 Neon (Low)" },
        { "modelId": "claude-opus-5-5-high", "name": "Claude Opus 5.5 (High)" },
        { "modelId": "claude-opus-5-5-low", "name": "Claude Opus 5.5 (Low)" },
    ])
    .to_string();
    let world = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_MODELS", &models)], |_, _| {});
    let cli = world.presets[1].clone();
    world.checked().await;
    within("the CLI's check", world.agents.look(&cli)).await;
    let rows = world.agents.picker_rows();
    let listed: Vec<(&str, &str)> = rows.iter().map(|row| (row["provider"].as_str().unwrap(), row["id"].as_str().unwrap())).collect();
    assert_eq!(listed, [("acp-antigravity", "gemini-4-neon"), ("acp-antigravity-cli", "claude-opus-5-5")]);
    let status = world.agents.status();
    assert_eq!(status["agents"][0]["models"], json!([{ "id": "gemini-4-neon", "name": "Gemini 4 Neon" }]));
    assert_eq!(status["agents"][1]["models"], json!([{ "id": "claude-opus-5-5", "name": "Claude Opus 5.5" }]));

    let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| 0_i64);
    for (preset, model, said) in [
        (
            &world.preset,
            "claude-opus-5-5",
            "Antigravity (acp-antigravity) does not run the model \"claude-opus-5-5\". Choose it under Antigravity (acp-antigravity-cli).",
        ),
        (
            &cli,
            "gemini-4-neon-high",
            "Antigravity (acp-antigravity-cli) does not run the model \"gemini-4-neon-high\". Choose it under Antigravity (acp-antigravity).",
        ),
        (&cli, "default", "Antigravity (acp-antigravity-cli) does not run its agent's default model. Choose it under Antigravity (acp-antigravity)."),
    ] {
        let end = within("the refused turn", world.serve_on(preset, model)).await;
        assert!(
            matches!(
                &end,
                TurnEnd::Failed { message, code: None, reported: false, notice: Some(n) }
                    if message == said && n.code == "acp-model-unsupported"
            ),
            "{model}: {end:?}"
        );
        let asked = within("the refused question", mixdog_acp::runs::ask_once(&world.agents, preset, model, "SUMMARIZE", "whoami", now.clone())).await;
        assert_eq!(asked, Err(said.to_owned()), "{model}");
    }
    assert!(world.agents.running(&thread()).is_none());
    assert_eq!((world.logged("session/set_model"), world.logged("session/prompt")), (0, 0), "{:?}", world.log());
}

/// A route on a model of the other preset is refused by that model first, whatever this preset's state: an official
/// server that is not installed is not what the user is told, and nothing is started.
#[tokio::test]
async fn a_route_on_the_other_presets_model_is_refused_by_the_model_before_the_presets_state() {
    let world = World::of(&["antigravity", "antigravity-cli"], &[], |_, _| {});
    #[allow(clippy::disallowed_methods, reason = "a test removes the build it installed")]
    std::fs::remove_file(world.dir.path().join("acp-agents").join("bin").join("antigravity").join("installed.json")).expect("the install");
    let end = within("the refused turn", world.serve_on(&world.preset, "claude-opus-5-5")).await;
    let said = "Antigravity (acp-antigravity) does not run the model \"claude-opus-5-5\". Choose it under Antigravity (acp-antigravity-cli).";
    assert!(
        matches!(
            &end,
            TurnEnd::Failed { message, code: None, reported: false, notice: Some(n) }
                if message == said && n.code == "acp-model-unsupported"
        ),
        "{end:?}"
    );
    let gemini = within("the turn on its own model", world.serve_on(&world.preset, "gemini-4-neon")).await;
    assert!(matches!(&gemini, TurnEnd::Failed { message, .. } if message.contains("is not installed")), "{gemini:?}");
    assert!(world.processes.list().is_empty(), "{:?}", world.log());
}

/// The official server starts once, when the first session needs it, however many sessions start at once, and serves
/// every later one; each session keeps its own folder, tool server with its own token, and settings.
#[tokio::test]
async fn one_official_server_serves_every_session_each_with_its_own_folder_tool_server_and_settings() {
    let (world, _tools) = handing_in(World::official_shared(&[]));
    let (a, b, c) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"), ThreadId::from("sess_c"));
    let (in_a, in_b) = (world.folder("a"), world.folder("b"));
    let rules = || Some("RULES".to_owned());
    let (first, second) = within("the first two sessions", async {
        tokio::join!(world.agents.session(&a, &world.preset, in_a.clone(), None, rules()), world.agents.session(&b, &world.preset, in_b.clone(), None, rules()))
    })
    .await;
    let (first, second) = (first.expect("a's agent"), second.expect("b's agent"));
    assert_eq!(world.server_temps().len(), 1, "the concurrent first opens started one server: {:?}", world.log());
    assert_eq!(first.connection.handle(), second.connection.handle());
    assert_ne!(first.session_id, second.session_id);

    assert_eq!(world.answer_in(&a, &in_a, "cwd").await, format!("cwd={}", in_a.as_path().display()));
    assert_eq!(world.answer_in(&b, &in_b, "cwd").await, format!("cwd={}", in_b.as_path().display()));
    let (url_a, token_a) = tool_server(&world.answer_in(&a, &in_a, "servers").await);
    let (url_b, token_b) = tool_server(&world.answer_in(&b, &in_b, "servers").await);
    assert!(url_a != url_b && token_a != token_b, "each session is handed a tool server of its own: {url_a} {url_b}");
    let handed = json!({ "antigravity": {
        "systemPrompt": { "append": "RULES" },
        "mcpMaxOutputBytes": mixdog_imaging::policy::IMAGE_TARGET_RAW_SIZE,
        "eagerMcpServers": ["mixdog"],
        "disabledTools": OFFICIAL_TOOLS,
    } });
    assert_eq!(meta_of(&world.answer_in(&a, &in_a, "meta").await), handed);
    assert_eq!(meta_of(&world.answer_in(&b, &in_b, "meta").await), handed);

    // A later session is the same server's.
    assert!(world.answer_in(&c, &world.cwd(), "whoami").await.starts_with("session=sess-3 resumed=false"));
    assert_eq!(world.agents.running(&c).expect("c's agent").connection.handle(), first.connection.handle());
    assert_eq!((world.server_temps().len(), world.logged("start acp")), (1, 1), "the one server, and no process for the check: {:?}", world.log());
}

/// What the server sends of a session reaches that session alone, while the others' turns run: its updates, its questions,
/// its reads, which are answered from its own folder only, and its prompt's answer; a read or a question that names no
/// session it holds open is refused. A cancel stops that session's prompt alone.
#[tokio::test]
async fn what_the_shared_server_sends_of_a_session_reaches_that_session_alone() {
    // Official Neon disables fs_read_text_file; opt in here to exercise shared-server read isolation.
    let world = World::of(&["antigravity"], &[], |preset, _| {
        preset.scope = mixdog_acp::preset::ProcessScope::Shared;
        preset.quirks.fs_read_text_file = true;
    });
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    let (in_a, in_b) = (world.folder("a"), world.folder("b"));
    #[allow(clippy::disallowed_methods, reason = "a test writes the files its sessions read")]
    {
        std::fs::write(in_a.as_path().join("a.txt"), "alpha").expect("a's file");
        std::fs::write(in_b.as_path().join("b.txt"), "beta").expect("b's file");
    }
    let (of_a, of_b) = (in_a.as_path().join("a.txt").display().to_string(), in_b.as_path().join("b.txt").display().to_string());
    // A's session opens first: it is the server's first.
    let whoami = world.answer_in(&a, &in_a, "whoami").await;
    assert!(whoami.starts_with("session=sess-1") && whoami.contains(" read=true "), "{whoami}");

    let (working, stop) = (Surface::default(), CancellationToken::new());
    let hanging = world.prompt_in(&a, &in_a, &working, "hang", None, stop.clone());
    let others = async {
        working.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        let read = Surface::default();
        let end = world.prompt_in(&b, &in_b, &read, &format!("read {of_b}"), None, CancellationToken::new()).await;
        assert_eq!(completed_text(&end), "read:beta");
        assert_eq!(read.streamed(), "read:beta", "only B's own reply");
        let end = world.prompt_in(&b, &in_b, &Surface::default(), &format!("read {of_a}"), None, CancellationToken::new()).await;
        assert!(completed_text(&end).starts_with("error:") && completed_text(&end).contains("outside the session's folder"), "{end:?}");
        for named in ["-", "sess-9"] {
            let end = world.prompt_in(&b, &in_b, &Surface::default(), &format!("readas {named} {of_b}"), None, CancellationToken::new()).await;
            assert_eq!(completed_text(&end), "error:the read names no session this client holds open", "{named}");
        }
        let end = world.prompt_in(&b, &in_b, &Surface::default(), "askas sess-9", None, CancellationToken::new()).await;
        assert_eq!(completed_text(&end), "cancelled", "a question about no open session is cancelled");
        let asked = Surface::default();
        let end = world.prompt_in(&b, &in_b, &asked, "permission", None, CancellationToken::new()).await;
        assert_eq!(completed_text(&end), "option:no");
        assert_eq!(asked.0.asks.lock().unwrap().len(), 1);
        // Only A's prompt is cancelled.
        stop.cancel();
    };
    let (end, ()) = within("the sessions' turns", async { tokio::join!(hanging, others) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    assert_eq!(working.streamed(), "working", "nothing of B's reached A's turn");
    assert!(working.0.asks.lock().unwrap().is_empty());
    world.logs("session/cancel sess-1").await;
    assert_eq!(world.logged("session/cancel sess-2"), 0, "{:?}", world.log());
    assert!(world.answer_in(&b, &in_b, "whoami").await.starts_with("session=sess-2"));
}

/// A model switch and a close act on their session alone: the other session keeps its model, and a session that closes
/// leaves the server (its tool server closed) while the server serves the others on.
#[tokio::test]
async fn a_model_switch_and_a_close_act_on_one_session_of_the_shared_server() {
    let models = json!([{ "modelId": "gemini-a", "name": "Gemini A" }, { "modelId": "gemini-b", "name": "Gemini B" }]).to_string();
    let (world, _tools) = handing_in(World::official_shared(&[("FAKE_AGENT_MODELS", &models)]));
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    let in_b = world.folder("b");
    let turns = Arc::new(Turns::default());
    let request = TurnRequest {
        thread: a.clone(),
        cwd: world.cwd(),
        stored: None,
        rules: Some("RULES".into()),
        input: json!({ "role": "user", "content": "whoami" }),
        conversation: turns.clone(),
        attachments: turns,
        last_context_tokens: None,
        context_window: None,
    };
    let context = TurnContext { model: "gemini-b".into(), ..world.context(CancellationToken::new()) };
    let end = within("A's turn", mixdog_acp::runs::serve(&world.agents, &world.preset, request, Arc::new(Surface::default()), context)).await;
    assert!(completed_text(&end).contains(" model=gemini-b "), "{end:?}");
    assert!(world.answer_in(&b, &in_b, "whoami").await.contains(" model=m1 "), "B's session keeps its own model");
    assert_eq!((world.logged("session/set_model sess-1"), world.logged("session/set_model sess-2")), (1, 0), "{:?}", world.log());

    let (url, _) = tool_server(&world.answer_in(&a, &world.cwd(), "servers").await);
    let port: u16 = url.trim_end_matches("/mcp").rsplit(':').next().and_then(|port| port.parse().ok()).expect("the port");
    let server = world.agents.running(&a).expect("a's agent").connection.clone();
    world.agents.release(&a);
    within("A's tool server to close", async {
        while tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(world.agents.running(&a).is_none());
    // The official server advertises no close: it keeps what it held for A until it exits, and serves B on meanwhile.
    let on_b = within("B's next turn", world.prompt_in(&b, &in_b, &Surface::default(), "whoami", Some("sess-2"), CancellationToken::new())).await;
    assert!(completed_text(&on_b).starts_with("session=sess-2 "), "{on_b:?}");
    assert_eq!(world.agents.running(&b).expect("b's agent").connection.handle(), server.handle());
    assert!(!server.exited().is_cancelled());
    assert_eq!(world.logged("session/resume sess-2"), 0, "{:?}", world.log());
}

/// A server that exits fails the turns running on it cleanly, and the next turn of each of its sessions starts one new
/// server, in which each session is resumed with its id, a tool server of its own again and all its settings.
#[tokio::test]
async fn an_exited_shared_server_fails_its_turns_and_the_next_ones_resume_their_sessions_in_one_new_server() {
    let (world, _tools) = handing_in(World::official_shared(&[]));
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    let (in_a, in_b) = (world.folder("a"), world.folder("b"));
    assert!(world.answer_in(&a, &in_a, "whoami").await.starts_with("session=sess-1"));
    assert!(world.answer_in(&b, &in_b, "whoami").await.starts_with("session=sess-2"));
    let (_, token) = tool_server(&world.answer_in(&a, &in_a, "servers").await);

    let working = Surface::default();
    let hanging = world.prompt_in(&a, &in_a, &working, "hang", None, CancellationToken::new());
    let dying = async {
        working.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        world.prompt_in(&b, &in_b, &Surface::default(), "die", None, CancellationToken::new()).await
    };
    let (hung, died) = within("the server's exit", async { tokio::join!(hanging, dying) }).await;
    assert!(matches!(died, TurnEnd::Failed { code: None, .. }), "{died:?}");
    assert!(matches!(&hung, TurnEnd::Failed { code: None, message, .. } if message.starts_with("the agent process ended")), "{hung:?}");
    let rows = working.rows();
    assert_eq!(rows.last().map(|row| row["content"].clone()), Some(json!("The agent's process ended before this call did.")), "{rows:?}");

    let handed = json!({ "antigravity": {
        "systemPrompt": { "append": "RULES" },
        "mcpMaxOutputBytes": mixdog_imaging::policy::IMAGE_TARGET_RAW_SIZE,
        "eagerMcpServers": ["mixdog"],
        "disabledTools": OFFICIAL_TOOLS,
    } });
    let (of_a, of_b) = (Surface::default(), Surface::default());
    let (again_a, again_b) = within("the next turns", async {
        tokio::join!(
            world.prompt_in(&a, &in_a, &of_a, "meta", Some("sess-1"), CancellationToken::new()),
            world.prompt_in(&b, &in_b, &of_b, "meta", Some("sess-2"), CancellationToken::new()),
        )
    })
    .await;
    assert_eq!((meta_of(completed_text(&again_a)), meta_of(completed_text(&again_b))), (handed.clone(), handed));
    assert_eq!(world.server_temps().len(), 2, "one new server for both: {:?}", world.log());
    assert_eq!((world.logged("session/resume sess-1"), world.logged("session/resume sess-2")), (1, 1), "{:?}", world.log());
    let (_, resumed) = tool_server(&world.answer_in(&a, &in_a, "servers").await);
    assert_ne!(resumed, token, "the resumed session is handed a new tool server");
}

/// What opens a session on the shared server beside another session's turn.
#[derive(Clone, Copy, Debug)]
enum Opener {
    Chat,
    Search,
    Image,
}

/// How long the agent stays silent while it holds an answer back: longer than any bound an open's wait was ever given
/// (ten seconds of silence, before the open waited for its answer however long it took).
const SILENCE: Duration = Duration::from_secs(15);

/// [`SILENCE`] passes at once on the clock of the code under test, as the user who waits on the agent lives it. The clock
/// is paused and a sleep of the whole silence is awaited: a paused clock moves only to the next deadline, once all that
/// runs is idle, so every timer armed before with an earlier deadline fires, and what it wakes runs, before the sleep
/// ends. The test's own budget ([`within`]) is real time, which this moves not.
async fn beyond_any_bound() {
    tokio::time::pause();
    tokio::time::sleep(SILENCE).await;
    tokio::time::resume();
}

/// A session opened by `opener` on the shared server while another session's turn works, its open answered only after the
/// agent was silent past [`SILENCE`] (and, with `traffic`, served a third session's turn meanwhile), is opened once its
/// answer comes: the working turn ends once, on the server it began on, and nothing is opened, started or asked twice.
async fn an_open_held_back_beside_a_working_turn(opener: Opener, traffic: bool) {
    let held = if traffic { "3" } else { "2" };
    let world = World::official_shared(&[("FAKE_AGENT_HOLD_NEW", held)]);
    let (a, c) = (ThreadId::from("sess_a"), ThreadId::from("sess_c"));
    let (in_a, in_c) = (world.folder("a"), world.folder("c"));
    let working = Surface::default();
    // The test's body lives on its thread's stack: the turns it runs at once are held on the heap, or in a debug build
    // they outgrow that stack together.
    let turn = Box::pin(world.prompt_in(&a, &in_a, &working, "hold a", None, CancellationToken::new()));
    let beside = async {
        let model = world.events.told("hold a").await;
        let server = world.agents.running(&a).expect("a's agent").connection.clone();
        if traffic {
            assert!(Box::pin(world.answer_in(&c, &in_c, "whoami")).await.starts_with("session=sess-2 "));
        }
        let wait = async {
            let (_, open) = world.events.after("held session/new ").await;
            beyond_any_bound().await;
            if traffic {
                let served = within("c's turn", Box::pin(world.prompt_in(&c, &in_c, &Surface::default(), "whoami", None, CancellationToken::new()))).await;
                assert!(completed_text(&served).starts_with("session=sess-2 "), "{served:?}");
                beyond_any_bound().await;
            }
            let kept = world.agents.running(&a).is_some_and(|session| !session.gone().is_cancelled() && session.connection.handle() == server.handle());
            let still = (kept, server.exited().is_cancelled(), world.logged("start acp"));
            // The agent answers the open.
            drop(open);
            still
        };
        let (opened, still) = tokio::join!(Box::pin(world.opened_beside(opener)), wait);
        // The working turn's model answers.
        drop(model);
        (opened, still)
    };
    let (ended, (opened, still)) = within("the turn and the open beside it", async { tokio::join!(turn, beside) }).await;
    assert_eq!(still, (true, false, 1), "{opener:?}: the silence ended the working turn's session or its server: {:?}", world.log());
    assert_eq!(completed_text(&ended), "working done", "{opener:?}");
    assert!(!opened.is_empty(), "{opener:?}");
    if let Opener::Chat = opener {
        assert!(opened.starts_with(&format!("session=sess-{held} resumed=false")), "{opened}");
    }
    let asked = |line: &str| world.log().iter().filter(|logged| *logged == line).count();
    assert_eq!(asked("session/new"), held.parse::<usize>().expect("a number"), "{opener:?}: {:?}", world.log());
    assert_eq!(asked("session/prompt sess-1"), 1, "{opener:?}: {:?}", world.log());
}

#[tokio::test]
async fn a_chat_open_held_back_past_any_silence_beside_a_working_turn_is_opened_once_and_ends_nothing() {
    an_open_held_back_beside_a_working_turn(Opener::Chat, false).await;
    an_open_held_back_beside_a_working_turn(Opener::Chat, true).await;
}

#[tokio::test]
async fn a_search_open_held_back_past_any_silence_beside_a_working_turn_is_opened_once_and_ends_nothing() {
    an_open_held_back_beside_a_working_turn(Opener::Search, false).await;
    an_open_held_back_beside_a_working_turn(Opener::Search, true).await;
}

#[tokio::test]
async fn an_image_open_held_back_past_any_silence_beside_a_working_turn_is_opened_once_and_ends_nothing() {
    an_open_held_back_beside_a_working_turn(Opener::Image, false).await;
    an_open_held_back_beside_a_working_turn(Opener::Image, true).await;
}

/// The tasks that run on the test's runtime, where the agents spawn theirs.
fn alive_tasks() -> usize {
    tokio::runtime::Handle::current().metrics().num_alive_tasks()
}

/// A turn stopped while the shared server holds back the answer to its session's open ends at once and keeps nothing of
/// it: the agent is told the open was given up, by its request's id, no task, waiter or lease is left for the open, the
/// server stays for a sibling's turn that goes on, and a session the agent opens all the same (`answers`) or never
/// (`!answers`) is no thread's.
#[tokio::test]
async fn a_turn_stopped_while_its_first_open_is_held_back_ends_at_once_and_keeps_nothing_of_it() {
    for answers in [true, false] {
        let world = World::official_shared(&[("FAKE_AGENT_HOLD_NEW", "2")]);
        let (b, in_b) = (ThreadId::from("sess_b"), world.folder("b"));
        let working = Surface::default();
        let sibling = world.prompt_in(&b, &in_b, &working, "hold b", None, CancellationToken::new());
        tokio::pin!(sibling);
        let model = within("the sibling's work", async {
            tokio::select! {
                end = &mut sibling => panic!("the sibling's turn ended early: {end:?}"),
                model = world.events.told("hold b") => model,
            }
        })
        .await;
        let server = world.agents.running(&b).expect("b's agent").connection.clone();
        let tasks = alive_tasks();

        let (surface, stop) = (Surface::default(), CancellationToken::new());
        let stopped =
            world.serve_with(&surface, json!({ "role": "user", "content": "whoami" }), None, Some("RULES"), "default", stop.clone(), Turns::default());
        tokio::pin!(stopped);
        let (id, open) = within("the held open", async {
            tokio::select! {
                end = &mut stopped => panic!("the turn ended before its open was answered: {end:?}"),
                held = world.events.after("held session/new ") => held,
            }
        })
        .await;
        stop.cancel();
        assert_eq!(within("the stopped turn", &mut stopped).await, TurnEnd::Interrupted, "answers={answers}");
        assert!(world.agents.running(&thread()).is_none(), "answers={answers}: the stopped open left the thread a session");
        drop(world.events.told(&format!("$/cancel_request {id}")).await);
        let left = (alive_tasks(), server.waiting_len(), world.agents.shared_leases(&world.preset.id));
        assert_eq!(left, (tasks, 0, Some(0)), "answers={answers}: what the stopped open left (tasks, waiters, leases)");
        assert!(!server.exited().is_cancelled(), "answers={answers}: the server stays for the sibling's turn");
        if answers {
            // The agent answers the open it was told was given up.
            drop(open);
            drop(world.events.told(&format!("answered session/new {id}")).await);
        }
        // The sibling's model answers: once its turn ended, what the agent wrote before its reply, a late answer among
        // it, has been read.
        drop(model);
        assert_eq!(completed_text(&within("the sibling's turn", &mut sibling).await), "working done", "answers={answers}");
        // The thread's next turn opens a session of its own. The one the agent opened late is nobody's, and a server that
        // cannot close it takes no session after it: that turn opens on the next server.
        let next = world.ask(&Surface::default(), "whoami", Turns::default()).await;
        let (first, servers) = if answers { ("session=sess-1 resumed=false", 2) } else { ("session=sess-3 resumed=false", 1) };
        assert!(completed_text(&next).starts_with(first), "answers={answers}: {next:?}");
        assert_eq!(world.logged("start acp"), servers, "answers={answers}: {:?}", world.log());
    }
}

/// A turn stopped while the shared server holds back its session's open ends that open alone: the agent is told the open
/// was given up, and a session it opens all the same (`answers`) is closed, while the server goes on with the idle
/// sessions of other threads on it as they were (no reopen) and takes the next open.
#[tokio::test]
async fn a_stopped_open_ends_that_open_alone_and_the_server_serves_its_idle_sessions_on() {
    for answers in [false, true] {
        // The server holds its third open back until the test lets it go on.
        let world = World::build(&[("FAKE_AGENT_HOLD_NEW", "3")], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
        let threads = [ThreadId::from("sess_t"), ThreadId::from("sess_u")];
        let folders = [world.folder("t"), world.folder("u")];
        for (n, (thread, folder)) in threads.iter().zip(&folders).enumerate() {
            let said = world.answer_in(thread, folder, "whoami").await;
            assert!(said.starts_with(&format!("session=sess-{} ", n + 1)), "{said}");
        }
        let idle: Vec<_> = threads.iter().map(|thread| world.agents.running(thread).expect("the thread's idle session")).collect();
        let server = idle[0].connection.clone();

        let (surface, stop) = (Surface::default(), CancellationToken::new());
        let whoami = json!({ "role": "user", "content": "whoami" });
        let stopped = world.serve_with(&surface, whoami, None, Some("RULES"), "default", stop.clone(), Turns::default());
        tokio::pin!(stopped);
        let (id, open) = within("the held open", async {
            tokio::select! {
                end = &mut stopped => panic!("the turn ended before its open was answered: {end:?}"),
                held = world.events.after("held session/new ") => held,
            }
        })
        .await;
        stop.cancel();
        assert_eq!(within("the stopped turn", &mut stopped).await, TurnEnd::Interrupted, "answers={answers}");
        drop(world.events.told(&format!("$/cancel_request {id}")).await);
        let open = if answers {
            drop(open);
            drop(world.events.told("session/close sess-3").await);
            None
        } else {
            Some(open)
        };

        assert!(!server.exited().is_cancelled(), "answers={answers}: the server stays");
        for (thread, session) in threads.iter().zip(&idle) {
            let running = world.agents.running(thread).expect("the thread keeps its session");
            assert!(Arc::ptr_eq(&running, session) && !session.gone().is_cancelled(), "answers={answers}: the idle session stays on the server");
        }
        for (n, (thread, folder)) in threads.iter().zip(&folders).enumerate() {
            let said = world.answer_in(thread, folder, "whoami").await;
            assert!(said.starts_with(&format!("session=sess-{} resumed=false", n + 1)), "answers={answers}: {said}");
        }
        let next = world.ask(&Surface::default(), "whoami", Turns::default()).await;
        assert!(completed_text(&next).starts_with("session=sess-4 resumed=false"), "answers={answers}: {next:?}");
        let on = world.agents.running(&thread()).expect("the next turn's session").connection.clone();
        assert_eq!(on.handle(), server.handle(), "answers={answers}: the next open is the same server's");
        assert_eq!((world.logged("session/resume"), world.logged("session/load")), (0, 0), "answers={answers}: nothing is reopened: {:?}", world.log());
        drop(open);
    }
}

/// A shared server whose `initialize` is never answered while it reads its input is stopped once no open waits for its
/// start any more: the stopped turn ends at once, the start's process ends as the end of its input ends it, and the next
/// open is not joined to that start but starts the next server, which serves it.
#[tokio::test]
async fn replacement_shared_server_stalled_initialize_is_stopped_once_no_open_waits_and_unblocks_later_opens() {
    // Every server holds its `initialize` back until the test lets it go on.
    let world = World::official_shared(&[("FAKE_AGENT_HOLD_INIT", "1")]);
    let whoami = || json!({ "role": "user", "content": "whoami" });
    let (surface, stop) = (Surface::default(), CancellationToken::new());
    let stopped = world.serve_with(&surface, whoami(), None, Some("RULES"), "default", stop.clone(), Turns::default());
    tokio::pin!(stopped);
    let _never = within("the held start", async {
        tokio::select! {
            end = &mut stopped => panic!("the turn ended before the server started: {end:?}"),
            held = world.events.told("held initialize") => held,
        }
    })
    .await;
    let stalled = world.live();
    assert_eq!(stalled.len(), 1, "the one start runs: {:?}", world.log());
    stop.cancel();
    assert_eq!(within("the stopped turn", &mut stopped).await, TurnEnd::Interrupted);
    assert_eq!(world.exited(&stalled[0]).await, CLOSED, "a start no open waits for is stopped");

    let surface = Surface::default();
    let next = world.serve_with(&surface, whoami(), None, Some("RULES"), "default", CancellationToken::new(), Turns::default());
    tokio::pin!(next);
    let started = within("the next start", async {
        tokio::select! {
            end = &mut next => panic!("the turn ended before its server started: {end:?}"),
            held = world.events.told("held initialize") => held,
        }
    })
    .await;
    drop(started);
    let next = within("the next turn", &mut next).await;
    assert!(completed_text(&next).starts_with("session=sess-1 resumed=false"), "{next:?}");
    assert_eq!(world.logged("start acp"), 2, "{:?}", world.log());
}

/// A turn stopped while the shared server holds back the reopen of its session ends at once: the agent is told the reopen
/// was given up, by its request's id, nothing of it is left on the server, and when the agent reopens the session all the
/// same, the session it reopened is closed as no thread's; a sibling's turn on the server goes on.
#[tokio::test]
async fn a_turn_stopped_while_its_reopen_is_held_back_gives_the_reopen_up_and_closes_what_it_reopened_late() {
    // The server holds its first reopen back until the test lets it go on.
    let world = World::build(&[("FAKE_AGENT_HOLD_REOPEN", "1")], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    let (b, in_b) = (ThreadId::from("sess_b"), world.folder("b"));
    let working = Surface::default();
    let sibling = world.prompt_in(&b, &in_b, &working, "hold b", None, CancellationToken::new());
    tokio::pin!(sibling);
    let model = within("the sibling's work", async {
        tokio::select! {
            end = &mut sibling => panic!("the sibling's turn ended early: {end:?}"),
            model = world.events.told("hold b") => model,
        }
    })
    .await;
    let server = world.agents.running(&b).expect("b's agent").connection.clone();
    let first = world.ask(&Surface::default(), "whoami", Turns::default()).await;
    assert!(completed_text(&first).starts_with("session=sess-2 "), "{first:?}");
    // The thread's session is let go of while it is idle, closed on the server: the next turn reopens it.
    world.agents.release_idle(&thread());
    drop(world.events.told("session/close sess-2").await);

    let (surface, stop) = (Surface::default(), CancellationToken::new());
    let whoami = json!({ "role": "user", "content": "whoami" });
    let stopped = world.serve_with(&surface, whoami, Some(held("sess-2")), Some("RULES"), "default", stop.clone(), Turns::default());
    tokio::pin!(stopped);
    let (id, reopen) = within("the held reopen", async {
        tokio::select! {
            end = &mut stopped => panic!("the turn ended before its reopen was answered: {end:?}"),
            held = world.events.after("held session/resume sess-2 ") => held,
        }
    })
    .await;
    stop.cancel();
    assert_eq!(within("the stopped turn", &mut stopped).await, TurnEnd::Interrupted);
    assert!(world.agents.running(&thread()).is_none(), "the stopped reopen left the thread a session");
    drop(world.events.told(&format!("$/cancel_request {id}")).await);
    // The idle session's farewell may still await its answer: only the reopen's own request is this turn's.
    let reopen_id: u64 = id.parse().expect("the reopen's request id");
    assert_eq!((server.waits_for(reopen_id), world.agents.shared_leases(&world.preset.id)), (false, Some(0)), "what the reopen left (waiter, leases)");

    // The agent reopens the session all the same: nobody holds it, and it is closed.
    drop(reopen);
    drop(world.events.told("session/close sess-2").await);
    assert!(!server.exited().is_cancelled(), "the server stays for the sibling's turn");
    drop(model);
    assert_eq!(completed_text(&within("the sibling's turn", &mut sibling).await), "working done");
}

/// A session the new server refuses to resume is opened anew, and the conversation is handed over as Mixdog's summary.
#[tokio::test]
async fn a_session_the_new_server_cannot_resume_is_opened_anew_with_the_conversations_summary() {
    let world = World::official(&[("FAKE_AGENT_FORGETS", "1")]);
    let input = || json!({ "role": "user", "content": "whoami" });
    let first = within("the first turn", world.serve(&Surface::default(), input(), None, "default", CancellationToken::new())).await;
    assert!(completed_text(&first).starts_with("session=sess-1 resumed=false"), "{first:?}");
    let server = world.agents.running(&thread()).expect("the session's agent").connection.clone();
    server.kill();
    within("the server's exit", server.exited().cancelled()).await;

    let surface = Surface::default();
    let turns = Turns { summary: Some(Ok("## User\nearlier talk")), ..Turns::default() };
    let end =
        within("the next turn", world.serve_with(&surface, input(), Some(held("sess-1")), Some("RULES"), "default", CancellationToken::new(), turns)).await;
    let said = completed_text(&end);
    assert!(said.starts_with("session=sess-2 resumed=false") && said.contains("## User\nearlier talk"), "{end:?}");
    assert_eq!(surface.notices(), ["Antigravity could not reopen its earlier session: the conversation above was summarized for the new one."]);
    assert_eq!((world.logged("session/resume sess-1"), world.server_temps().len()), (1, 2), "{:?}", world.log());
}

/// A shared server that advertises no close keeps what it held for a session that left it until it exits. From the first
/// such leave it takes no session: the session it still serves goes on there, the sessions after go to a new server, and
/// it exits, by the end of its input and with nothing it unpacked left, once its last session leaves. Once no session is
/// held no server runs until the next turn starts one.
#[tokio::test]
async fn a_shared_server_runs_while_a_session_uses_it_and_closes_once_none_does() {
    let world = World::official_shared(&[]);
    let (a, b, c) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"), ThreadId::from("sess_c"));
    world.answer_in(&a, &world.cwd(), "whoami").await;
    world.answer_in(&b, &world.cwd(), "whoami").await;
    let server = world.agents.running(&a).expect("a's agent").connection.clone();
    let temp = world.server_temps().pop().expect("the server's temporary folder");
    assert!(exists(&temp.join("_MEIfake")));

    // B leaves: A goes on on the server it opened on, and the next session opens on a new server.
    world.agents.release(&b);
    assert!(world.answer_in(&a, &world.cwd(), "whoami").await.starts_with("session=sess-1 "));
    assert_eq!(world.agents.running(&a).expect("a's agent").connection.handle(), server.handle(), "A is neither ended nor moved");
    assert!(world.answer_in(&c, &world.cwd(), "whoami").await.starts_with("session=sess-1 resumed=false"));
    let server2 = world.agents.running(&c).expect("c's agent").connection.clone();
    assert_ne!(server2.handle(), server.handle(), "the session after the leave is on a new server");
    assert!(!server.exited().is_cancelled(), "the first server serves A on");
    assert_eq!((world.logged("start acp"), world.logged("session/resume")), (2, 0), "{:?}", world.log());

    // A, the last session of the first server, leaves: that server exits as the end of its input ends it.
    world.agents.release(&a);
    within("the first server's exit", server.exited().cancelled()).await;
    assert_eq!(world.exit_of(server.handle()), Some(CLOSED), "closed by the end of its input");
    assert_eq!(world.logged("eof"), 1);
    assert!(!exists(&temp), "{temp:?}");
    assert!(!server2.exited().is_cancelled(), "the second server serves C on");

    world.agents.release(&c);
    within("the second server's exit", server2.exited().cancelled()).await;
    assert_eq!(world.exit_of(server2.handle()), Some(CLOSED), "closed by the end of its input");
    assert_eq!(world.logged("eof"), 2);
    assert_eq!(world.logged("start acp"), 2, "no server starts while no session is held: {:?}", world.log());
    assert!(world.answer_in(&b, &world.cwd(), "whoami").await.starts_with("session=sess-1 resumed=false"));
    assert_eq!((world.server_temps().len(), world.logged("start acp")), (3, 3), "{:?}", world.log());
}

/// A shared server that advertises `session/close` stays the one server of its preset when a session leaves it: the
/// session is closed there, and the next one opens on it.
#[tokio::test]
async fn a_shared_server_that_closes_its_sessions_stays_the_one_server_when_a_session_leaves() {
    let world = World::build(&[], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    let (a, b, c) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"), ThreadId::from("sess_c"));
    assert!(world.answer_in(&a, &world.cwd(), "whoami").await.starts_with("session=sess-1 "));
    assert!(world.answer_in(&b, &world.cwd(), "whoami").await.starts_with("session=sess-2 "));
    let server = world.agents.running(&a).expect("a's agent").connection.clone();
    let starts = world.logged("start acp");

    world.agents.release(&b);
    drop(world.events.told("session/close sess-2").await);
    assert!(world.answer_in(&c, &world.cwd(), "whoami").await.starts_with("session=sess-3 "));
    assert_eq!(world.agents.running(&c).expect("c's agent").connection.handle(), server.handle(), "the next session opens on the same server");
    assert_eq!(world.logged("start acp"), starts, "no other server starts: {:?}", world.log());
    assert!(!server.exited().is_cancelled());
}

/// Each start of the server has a temporary folder of its own under `temp_dir` (outside `data_dir`), removed once it
/// exits however it ended; the daemon's start removes those that daemons gone since left behind (including pre-upgrade
/// leftovers under legacy `<data_dir>/tmp`), and keeps those of the daemon that runs.
#[tokio::test]
async fn each_server_start_has_its_own_temporary_folder_and_those_of_gone_daemons_are_swept() {
    let world = World::official(&[]);
    let tmp = world.dir.path().join("runtime-tmp");
    let data_dir = world.dir.path().join("acp-agents");
    let legacy_tmp = data_dir.join("tmp");
    let (gone, legacy_gone, own) = (tmp.join("pid-2000000000-3"), legacy_tmp.join("pid-2000000000-4"), tmp.join(format!("pid-{}-999999", std::process::id())));
    #[allow(clippy::disallowed_methods, reason = "a test leaves what daemons left behind")]
    {
        std::fs::create_dir_all(gone.join("_MEI123")).expect("a gone daemon's folder");
        std::fs::write(gone.join("_MEI123").join("python3.dll"), "unpacked").expect("its file");
        std::fs::create_dir_all(legacy_gone.join("_MEI456")).expect("a legacy gone daemon's folder");
        std::fs::write(legacy_gone.join("_MEI456").join("python3.dll"), "unpacked").expect("its legacy file");
        std::fs::create_dir_all(&own).expect("this daemon's folder");
    }
    // As the daemon's start sweeps them.
    within("the sweep", world.agents.sweep_leftovers()).await;
    assert!(!exists(&gone) && !exists(&legacy_gone) && exists(&own));
    world.answer_in(&thread(), &world.cwd(), "whoami").await;
    let temp = world.server_temps().pop().expect("the server's temporary folder");
    assert!(temp.starts_with(&tmp), "server temp must live under temp_dir: {temp:?}");
    assert!(!temp.starts_with(&data_dir), "server temp must not live under data_dir: {temp:?}");
    assert!(temp.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with(&format!("pid-{}-", std::process::id()))), "{temp:?}");
    assert!(exists(&temp.join("_MEIfake")));
    // A server ended by force leaves nothing either.
    let server = world.agents.running(&thread()).expect("the session's agent").connection.clone();
    server.kill();
    within("the server's exit", server.exited().cancelled()).await;
    assert!(!exists(&temp), "{temp:?}");
}

/// The app's stop closes every shared server as the end of its input closes it, and nothing it unpacked is left.
#[tokio::test]
async fn the_apps_stop_closes_the_shared_server_and_leaves_nothing_it_unpacked() {
    let world = World::official_shared(&[]);
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    world.answer_in(&a, &world.cwd(), "whoami").await;
    world.answer_in(&b, &world.folder("b"), "whoami").await;
    let server = world.agents.running(&a).expect("a's agent").connection.clone();
    let temp = world.server_temps().pop().expect("the server's temporary folder");
    assert!(exists(&temp.join("_MEIfake")));
    within("the stop", world.agents.shutdown()).await;
    assert_eq!(world.exit_of(server.handle()), Some(CLOSED), "closed by the end of its input");
    assert_eq!(world.logged("eof"), 1);
    assert!(!exists(&temp), "{temp:?}");
}

/// The CLI's preset starts a process of its own for each session, as before.
#[tokio::test]
async fn the_clis_sessions_each_run_in_a_process_of_their_own() {
    let world = World::new(&[]);
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    assert!(world.answer_in(&a, &world.cwd(), "whoami").await.starts_with("session=sess-1"));
    assert!(world.answer_in(&b, &world.cwd(), "whoami").await.starts_with("session=sess-1"));
    let (first, second) = (world.agents.running(&a).expect("a's agent"), world.agents.running(&b).expect("b's agent"));
    assert_ne!(first.connection.handle(), second.connection.handle());
    assert_eq!(world.logged("start acp"), 3, "the check's process and one per session");
    world.agents.release(&a);
    within("a's exit", first.connection.exited().cancelled()).await;
    assert!(!second.connection.exited().is_cancelled());
}

/// A route that moves to the other preset of the agent ends the thread's session on the one it leaves: on the shared
/// server only that session leaves it, and the server serves the others on.
#[tokio::test]
async fn a_route_moved_to_the_other_preset_takes_the_threads_session_off_the_shared_server_alone() {
    let world = World::of(&["antigravity", "antigravity-cli"], &[], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    world.answer_in(&a, &world.cwd(), "whoami").await;
    world.answer_in(&b, &world.folder("b"), "whoami").await;
    let server = world.agents.running(&a).expect("a's agent").connection.clone();
    let writer = AgentRouteWriter { inner: Arc::new(Routes::default()), agents: world.agents.clone() };
    let route = |provider: &str| json!({ "provider": provider, "model": "default" }).as_object().cloned().expect("a route");
    writer.set_route_state(&a, route("acp-antigravity"));
    assert!(world.agents.running(&a).is_some(), "a route change on the same preset keeps the session");
    writer.set_route_state(&a, route("acp-antigravity-cli"));
    assert!(world.agents.running(&a).is_none());
    let on_b = within("B's next turn", world.prompt_in(&b, &world.folder("b"), &Surface::default(), "whoami", Some("sess-2"), CancellationToken::new())).await;
    assert!(completed_text(&on_b).starts_with("session=sess-2 "), "{on_b:?}");
    assert_eq!(world.agents.running(&b).expect("b's agent").connection.handle(), server.handle(), "the server serves B on");
    assert_eq!((world.logged("eof"), world.logged("session/resume sess-2")), (0, 0), "{:?}", world.log());
}

/// A reply an agent's session began on its own is the route's of that session's preset: a wake served on the other preset
/// (the route moved meanwhile) shows nothing of it and starts no turn in the agent.
#[tokio::test]
async fn a_wake_on_another_presets_route_shows_nothing_of_the_reply() {
    let world = World::of(&["antigravity-cli", "antigravity"], &[], |preset, _| preset.quirks.runs_default = true);
    let official = world.presets[1].clone();
    within("the turn", world.prompt(&thread(), &Surface::default(), "background", None, CancellationToken::new())).await;
    world.wakes(1).await;
    let session = world.agents.running(&thread()).expect("the session's agent");
    let wake = json!({ "role": "user", "content": WAKE_TEXT, "meta": { "source": "task-notification" } });
    let turns = Arc::new(Turns::default());
    let request = TurnRequest {
        thread: thread(),
        cwd: world.cwd(),
        stored: None,
        rules: Some("RULES".into()),
        input: wake,
        conversation: turns.clone(),
        attachments: turns,
        last_context_tokens: None,
        context_window: None,
    };
    let surface = Surface::default();
    let end =
        within("the wake", mixdog_acp::runs::serve(&world.agents, &official, request, Arc::new(surface.clone()), world.context(CancellationToken::new())))
            .await;
    assert_eq!(end, TurnEnd::Completed { text: String::new(), stop_reason: None, tool_calls: 0 });
    assert!(surface.rows().is_empty(), "{:?}", surface.rows());
    assert!(session.woken(), "the reply waits for its own route's turn");
    assert_eq!(world.logged("session/prompt"), 1);
}

/// The folder of the official server's builds in the world's folder.
fn builds_of(world: &World) -> std::path::PathBuf {
    world.dir.path().join("acp-agents").join("bin").join("antigravity")
}

#[allow(clippy::disallowed_methods, reason = "a test reads what Mixdog keeps")]
fn read_json(path: &std::path::Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))).expect("JSON")
}

#[allow(clippy::disallowed_methods, reason = "a test reads the official server's home")]
fn credential_of(world: &World) -> Option<String> {
    std::fs::read_to_string(home_of(world.dir.path(), "antigravity").join("antigravity-acp").join("acp_token.json")).ok()
}

/// The sign-ins' staging homes left beside the agents' homes.
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "a test lists the agents' homes")]
fn staging_homes(world: &World) -> Vec<std::path::PathBuf> {
    let homes = world.dir.path().join("acp-agents").join("homes");
    let entries = std::fs::read_dir(homes).map(|entries| entries.filter_map(Result::ok).map(|entry| entry.path()).collect::<Vec<_>>()).unwrap_or_default();
    entries.into_iter().filter(|path| path.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.contains(".login-"))).collect()
}

/// The feature's install takes the official server from the ACP registry: the build for this system with its own
/// arguments, named by `installed.json`, and never one from a host the preset does not name. A check of the installed
/// build brings it to the registry's newest, never while its server runs, and keeps it where the registry cannot be
/// reached.
#[tokio::test]
async fn the_official_server_is_installed_from_the_registry_and_kept_current_only_while_it_does_not_run() {
    let world = World::official(&[]);
    let builds = builds_of(&world);
    #[allow(clippy::disallowed_methods, reason = "a test removes the build it installed")]
    std::fs::remove_file(builds.join("installed.json")).expect("the install");
    world.registry.offer("1.5.2", "https://downloads.example/agy-acp-server.zip");
    let refused = within("the refused install", world.agents.install()).await.expect_err("a build from another host");
    assert!(refused.contains("is not on a host the build may come from"), "{refused}");
    assert!(world.registry.downloads().is_empty());

    world.registry.offer("1.5.2", ARCHIVE);
    within("the install", world.agents.install()).await.expect("the install");
    assert_eq!(world.registry.downloads(), [ARCHIVE]);
    let installed = read_json(&builds.join("installed.json"));
    assert_eq!((&installed["version"], &installed["args"]), (&json!("1.5.2"), &json!(["--uid="])), "{installed}");
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["version"], &agent["lastError"]), (&json!("ready"), &json!("1.5.2"), &Value::Null), "{agent}");
    // A session's server is the build, started with the build's own arguments.
    assert!(world.answer_in(&thread(), &world.cwd(), "whoami").await.starts_with("session=sess-1"));
    let home = home_of(world.dir.path(), "antigravity");
    assert!(world.logged(&format!("official args=--uid= GEMINI_HOME={} AGY_ACP_FORCE_FILE_STORAGE=1", home.display())) >= 1, "{:?}", world.log());

    // A newer build is not installed while the server runs.
    world.registry.offer("1.5.3", ARCHIVE);
    assert_eq!(world.checked().await["version"], "1.5.2");
    assert_eq!(world.registry.downloads().len(), 1);

    let server = world.agents.running(&thread()).expect("the session's agent").connection.clone();
    world.agents.release_all();
    within("the server's exit", server.exited().cancelled()).await;
    #[allow(clippy::disallowed_methods, reason = "the fake names the version of the build it was unpacked as")]
    std::fs::write(world.dir.path().join("version"), "1.5.3").expect("the fake's version");
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["version"], &agent["lastError"]), (&json!("ready"), &json!("1.5.3"), &Value::Null), "{agent}");
    assert_eq!(world.registry.downloads().len(), 2);
    assert_eq!(read_json(&builds.join("installed.json"))["version"], "1.5.3");
    assert!(exists(&builds.join("1.5.3")) && !exists(&builds.join("1.5.2")), "the build replaced is removed");

    // A registry that cannot be reached leaves the installed build as it is, with no failure to tell.
    *world.registry.index.lock().unwrap() = None;
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["version"], &agent["lastError"]), (&json!("ready"), &json!("1.5.3"), &Value::Null), "{agent}");
    assert_eq!(world.registry.downloads().len(), 2);
}

/// The official server's preset as it ships: held at one version, the registry not followed.
fn hold(preset: &mut AgentPreset, _: &std::path::Path) {
    let shipped = mixdog_acp::preset::test_presets().into_iter().find(|preset| preset.id == "antigravity").expect("the official preset");
    let (Distribution::Registry { source: held, .. }, Distribution::Registry { source, .. }) = (shipped.distribution, &mut preset.distribution) else {
        panic!("the official server is a registry agent")
    };
    *source = held;
}

/// The build of the held official server for this system, as the shipped preset names it; `None` on a system it has no
/// build for (an Intel Mac, where the preset is unsupported).
fn held_build() -> Option<mixdog_acp::preset::PinnedBuild> {
    let shipped = mixdog_acp::preset::test_presets().into_iter().find(|preset| preset.id == "antigravity").expect("the official preset");
    let Distribution::Registry { source: BuildSource::Pinned { builds, .. }, .. } = shipped.distribution else { panic!("the official server is held") };
    let target = mixdog_acp::registry::this_target()?;
    builds.into_iter().find(|build| build.target == target)
}

/// On a system the held server has no build for, the shipped preset is unsupported: an install and a check fetch
/// nothing, and Settings says so, naming no held version.
async fn the_held_server_is_unsupported_here() {
    let world = World::of(&["antigravity"], &[], hold);
    world.registry.offer("1.5.29", ARCHIVE);
    let _ = within("the install", world.agents.install()).await;
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["heldAt"]), (&json!("unsupported"), &Value::Null), "{agent}");
    assert!(world.registry.downloads().is_empty(), "{:?}", world.registry.downloads());
}

/// A fresh install of the official server fetches the held 1.5.2 from Google's own address for this system, checked
/// against the digest held for it, with the registry not read; Settings shows it held at that version.
#[tokio::test]
async fn a_fresh_install_of_the_official_server_fetches_its_held_build() {
    let Some(pinned) = held_build() else { return the_held_server_is_unsupported_here().await };
    let world = World::of(&["antigravity"], &[], hold);
    let builds = builds_of(&world);
    #[allow(clippy::disallowed_methods, reason = "a test removes the build it installed")]
    std::fs::remove_file(builds.join("installed.json")).expect("the install");
    *world.registry.serves.lock().unwrap() = Some(pinned.sha256.clone());
    within("the install", world.agents.install()).await.expect("the install");
    assert_eq!(world.registry.downloads(), [pinned.archive.clone()]);
    assert!(pinned.archive.starts_with("https://dl.google.com/agy-extensions/releases/") && pinned.archive.contains("/agy-acp-server-1.5.2-"), "{pinned:?}");
    let installed = read_json(&builds.join("installed.json"));
    assert_eq!((&installed["version"], &installed["sha256"]), (&json!("1.5.2"), &json!(pinned.sha256)), "{installed}");
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["version"], &agent["lastError"]), (&json!("ready"), &json!("1.5.2"), &Value::Null), "{agent}");
    assert_eq!(agent["heldAt"], "1.5.2", "Settings shows the version it is held at");
    assert_eq!(world.registry.index_reads.load(Ordering::SeqCst), 0, "the registry is not read");
}

/// The registry's `antigravity-acp` now names another program at a newer version: an install of the official server
/// still fetches the held build, never what the registry offers.
#[tokio::test]
async fn an_install_of_the_official_server_ignores_the_registrys_offer() {
    let Some(pinned) = held_build() else { return the_held_server_is_unsupported_here().await };
    let world = World::of(&["antigravity"], &[], hold);
    let builds = builds_of(&world);
    #[allow(clippy::disallowed_methods, reason = "a test removes the build it installed")]
    std::fs::remove_file(builds.join("installed.json")).expect("the install");
    world.registry.offer("1.5.29", ARCHIVE);
    within("the install", world.agents.install()).await.expect("the install");
    assert_eq!(world.registry.downloads(), [pinned.archive]);
    assert_eq!(read_json(&builds.join("installed.json"))["version"], "1.5.2");
    assert_eq!(world.registry.index_reads.load(Ordering::SeqCst), 0, "the registry is not read");
}

/// A working install of the held version is left exactly as it is by an install and by a check, whatever newer build
/// the registry offers: nothing is downloaded and no update is tried.
#[tokio::test]
async fn an_existing_install_of_the_official_server_is_kept_as_it_is() {
    if held_build().is_none() {
        return the_held_server_is_unsupported_here().await;
    }
    let world = World::of(&["antigravity"], &[], hold);
    let record = builds_of(&world).join("installed.json");
    #[allow(clippy::disallowed_methods, reason = "a test reads the install record as it was")]
    let before = std::fs::read_to_string(&record).expect("the install record");
    world.registry.offer("1.5.29", ARCHIVE);
    within("the install", world.agents.install()).await.expect("the install");
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["version"], &agent["lastError"]), (&json!("ready"), &json!("1.5.2"), &Value::Null), "{agent}");
    assert_eq!(agent["heldAt"], "1.5.2", "Settings shows the version it is held at");
    assert!(world.registry.downloads().is_empty(), "{:?}", world.registry.downloads());
    #[allow(clippy::disallowed_methods, reason = "a test reads the install record after")]
    let after = std::fs::read_to_string(&record).expect("the install record");
    assert_eq!(after, before);
}

/// An install of the official server older than the held version is replaced by the held build at a check while it
/// does not run; one newer than it is kept as it is, Settings naming the held version beside it.
#[tokio::test]
async fn an_older_install_of_the_official_server_is_replaced_by_the_held_build_and_a_newer_one_kept() {
    let Some(pinned) = held_build() else { return the_held_server_is_unsupported_here().await };
    let older = World::of(&["antigravity"], &[("FAKE_AGENT_VERSION", "1.5.1")], hold);
    older.registry.offer("1.5.29", ARCHIVE);
    #[allow(clippy::disallowed_methods, reason = "the fake names the version of the build it was unpacked as")]
    std::fs::write(older.dir.path().join("version"), "1.5.2").expect("the fake's version");
    let agent = older.checked().await;
    assert_eq!(
        (&agent["state"], &agent["version"], &agent["lastError"], &agent["heldAt"]),
        (&json!("ready"), &json!("1.5.2"), &Value::Null, &json!("1.5.2")),
        "{agent}"
    );
    assert_eq!(older.registry.downloads(), [pinned.archive]);
    let builds = builds_of(&older);
    assert_eq!(read_json(&builds.join("installed.json"))["version"], "1.5.2");
    assert!(exists(&builds.join("1.5.2")) && !exists(&builds.join("1.5.1")), "the build replaced is removed");

    let newer = World::of(&["antigravity"], &[("FAKE_AGENT_VERSION", "1.5.3")], hold);
    newer.registry.offer("1.5.29", ARCHIVE);
    let agent = newer.checked().await;
    assert_eq!(
        (&agent["state"], &agent["version"], &agent["lastError"], &agent["heldAt"]),
        (&json!("ready"), &json!("1.5.3"), &Value::Null, &json!("1.5.2")),
        "{agent}"
    );
    assert!(newer.registry.downloads().is_empty(), "{:?}", newer.registry.downloads());
    assert_eq!(read_json(&builds_of(&newer).join("installed.json"))["version"], "1.5.3");
}

/// Where the official server is not supported, nothing is held for it: no build is offered and Settings names no held
/// version.
#[tokio::test]
async fn an_unsupported_official_server_names_no_held_version() {
    let world = World::of(&["antigravity"], &[], |preset, dir| {
        hold(preset, dir);
        let Distribution::Registry { supported, .. } = &mut preset.distribution else { panic!("the official server is a registry agent") };
        *supported = false;
    });
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["heldAt"]), (&json!("unsupported"), &Value::Null), "{agent}");
    assert!(world.registry.downloads().is_empty(), "{:?}", world.registry.downloads());
}

/// An archive whose SHA-256 is not the one held for it is refused before anything of it is installed, and the install
/// says why.
#[tokio::test]
async fn an_official_server_archive_with_another_digest_is_refused() {
    let Some(pinned) = held_build() else { return the_held_server_is_unsupported_here().await };
    let world = World::of(&["antigravity"], &[], hold);
    let builds = builds_of(&world);
    #[allow(clippy::disallowed_methods, reason = "a test removes the build it installed")]
    std::fs::remove_file(builds.join("installed.json")).expect("the install");
    let other = "0".repeat(64);
    *world.registry.serves.lock().unwrap() = Some(other.clone());
    let failed = within("the install", world.agents.install()).await.expect_err("a refused archive");
    let why = format!("the archive {} was refused: its SHA-256 is {other}, not the expected {}", pinned.archive, pinned.sha256);
    assert_eq!(failed, format!("Antigravity could not be installed: {why}"));
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["lastError"]), (&json!("notInstalled"), &json!({ "action": "install", "message": why })), "{agent}");
    assert!(!exists(&builds.join("installed.json")));
}

/// Turning the feature off ends a download of the official server at once, and the next install clears what it left.
#[tokio::test]
async fn turning_the_feature_off_ends_a_download_of_the_official_server() {
    let world = World::official(&[]);
    let builds = builds_of(&world);
    #[allow(clippy::disallowed_methods, reason = "a test removes the build it installed")]
    std::fs::remove_file(builds.join("installed.json")).expect("the install");
    world.registry.offer("1.5.2", ARCHIVE);
    world.registry.hangs.store(true, Ordering::SeqCst);
    let installing = world.agents.install();
    let off = async {
        while world.registry.downloads().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(world.agents.status()["agents"][0]["state"], "installing");
        world.enabled.store(false, Ordering::SeqCst);
        world.agents.status();
    };
    let (installed, ()) = within("the install's end", async { tokio::join!(installing, off) }).await;
    assert_eq!(installed, Err("ACP agents were turned off before the install ended.".to_owned()));
    assert!(!exists(&builds.join("installed.json")));

    world.enabled.store(true, Ordering::SeqCst);
    world.registry.hangs.store(false, Ordering::SeqCst);
    within("the install", world.agents.install()).await.expect("the install");
    #[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "a test lists the builds' folder")]
    let left: Vec<String> =
        std::fs::read_dir(&builds).expect("the builds").filter_map(Result::ok).map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
    assert!(!left.iter().any(|name| name.starts_with(".staging-")), "{left:?}");
}

/// A build whose program is gone (deleted, or quarantined by an antivirus) is no build: a check finds the official server
/// not installed, and the install puts it back.
#[tokio::test]
async fn a_build_whose_program_is_gone_is_not_installed_and_the_install_puts_it_back() {
    let world = World::official(&[]);
    let builds = builds_of(&world);
    let record = json!({ "version": "1.5.2", "cmd": "agy_acp_server.exe", "args": [], "sha256": "" });
    #[allow(clippy::disallowed_methods, reason = "a test names a build whose program is gone")]
    std::fs::write(builds.join("installed.json"), record.to_string()).expect("the record");
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["canInstall"]), (&json!("notInstalled"), &json!(true)), "{agent}");

    world.registry.offer("1.5.2", ARCHIVE);
    within("the install", world.agents.install()).await.expect("the install");
    assert_eq!(world.registry.downloads(), [ARCHIVE]);
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["version"]), (&json!("ready"), &json!("1.5.2")), "{agent}");
}

/// A build whose helper binary (`localharness_external[.exe]`) is gone while `installed.json` and the server remain is
/// incomplete: a check finds it not installed, and the install repairs it.
#[tokio::test]
async fn a_build_whose_helper_is_gone_is_not_installed_and_the_install_puts_it_back() {
    let world = World::official(&[]);
    let builds = builds_of(&world);
    let helper = if cfg!(windows) { "localharness_external.exe" } else { "localharness_external" };
    let helper_path = builds.join("1.5.2").join(helper);
    assert!(exists(&helper_path));
    #[allow(clippy::disallowed_methods, reason = "a test removes the build's helper binary")]
    std::fs::remove_file(&helper_path).expect("the helper");
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["canInstall"]), (&json!("notInstalled"), &json!(true)), "{agent}");

    world.registry.offer("1.5.2", ARCHIVE);
    within("the install", world.agents.install()).await.expect("the install");
    assert_eq!(world.registry.downloads(), [ARCHIVE]);
    assert!(exists(&helper_path));
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["version"]), (&json!("ready"), &json!("1.5.2")), "{agent}");
}

/// An install ended while its unpack still writes into its folder leaves that unpack to finish before the next install
/// clears away what it left: nothing of the next one starts meanwhile, and no folder of the ended one is left after.
#[tokio::test]
async fn the_next_install_waits_for_an_ended_unpack_before_it_clears_what_that_left() {
    let world = World::official(&[]);
    let builds = builds_of(&world);
    #[allow(clippy::disallowed_methods, reason = "a test removes the build it installed")]
    std::fs::remove_file(builds.join("installed.json")).expect("the install");
    world.registry.offer("1.5.2", ARCHIVE);
    world.registry.hangs.store(true, Ordering::SeqCst);
    world.registry.lingers.store(true, Ordering::SeqCst);
    let first_entered = world.registry.entered.notified();
    tokio::pin!(first_entered);
    first_entered.as_mut().enable();
    let installing = world.agents.install();
    let off = async {
        first_entered.await;
        world.enabled.store(false, Ordering::SeqCst);
        world.agents.status();
    };
    let (installed, ()) = within("the install's end", async { tokio::join!(installing, off) }).await;
    assert_eq!(installed, Err("ACP agents were turned off before the install ended.".to_owned()));

    world.enabled.store(true, Ordering::SeqCst);
    world.registry.hangs.store(false, Ordering::SeqCst);
    let late_done = world.registry.late_done.notified();
    tokio::pin!(late_done);
    late_done.as_mut().enable();
    let again = world.agents.install();
    let finish = async {
        loop {
            let changed = world.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if world.agents.status()["agents"][0]["state"] == "installing" {
                break;
            }
            changed.await;
        }
        assert_eq!(world.registry.downloads().len(), 1, "the next install started while the ended unpack still wrote");
        world.registry.finish.notify_one();
        late_done.await;
    };
    let (installed, ()) = within("the install", async { tokio::join!(again, finish) }).await;
    installed.expect("the install");
    assert_eq!(world.registry.downloads().len(), 2);
    #[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "a test lists the builds' folder")]
    let left: Vec<String> =
        std::fs::read_dir(&builds).expect("the builds").filter_map(Result::ok).map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
    assert!(!left.iter().any(|name| name.starts_with(".staging-")), "{left:?}");
}

/// The official server signs in on its own, in a home Mixdog keeps: as shipped, each of its sessions runs a server of its
/// own, and its quota is the answer to `/usage` of a server started for the read under that sign-in, which ends with
/// the answer. It is never the Antigravity CLI's report, which is of the CLI's sign-in; the CLI's own quota is.
#[tokio::test]
async fn the_official_servers_quota_is_never_the_antigravity_cli_report() {
    let world = World::of(&["antigravity", "antigravity-cli"], &[], |_, _| {});
    assert_eq!(world.preset.scope, mixdog_acp::preset::ProcessScope::PerSessionServer, "the shipped configuration");
    let cli = world.agents.presets().iter().find(|p| p.id == "antigravity-cli").expect("cli preset").clone();
    assert!(matches!(within("official look", world.agents.look(&world.preset)).await, Some(Readiness::Ready { .. })));
    assert!(world.agents.reports_usage(&world.preset), "its own sign-in is ready");
    assert!(matches!(within("cli look", world.agents.look(&cli)).await, Some(Readiness::Ready { .. })));
    let starts = world.logged("start acp");
    let report = within("the official report", world.agents.usage(&world.preset)).await.expect("the server is asked").expect("the report");
    let weekly = &report["groups"].as_array().and_then(|groups| groups.last()).expect("a group")["buckets"][0];
    assert_eq!((&weekly["id"], &weekly["remaining_fraction"]), (&json!("3p-weekly"), &json!(0.65)), "the server's own answer: {report}");
    assert_eq!((world.logged("usage"), world.logged("usage prompt"), world.logged("start acp")), (0, 1, starts + 1), "{:?}", world.log());

    let report = within("the CLI's report", world.agents.usage(&cli)).await.expect("a ready CLI is asked").expect("the report");
    assert!(report["groups"].as_array().is_some_and(|groups| !groups.is_empty()), "{report}");
    assert_eq!((world.logged("usage"), world.logged("usage prompt")), (1, 1));
}

/// While the official server serves a session, its quota is that server's own answer to its `/usage` command, on one
/// session kept for it. The CLI's quota is always the CLI's report, never that answer: the two sign in on their own. No
/// server is started for the quota.
#[tokio::test]
async fn a_running_official_server_answers_its_own_quota_and_never_the_clis() {
    let world = World::of(&["antigravity", "antigravity-cli"], &[], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    let cli = world.agents.presets().iter().find(|p| p.id == "antigravity-cli").expect("cli preset").clone();
    assert!(matches!(within("official look", world.agents.look(&world.preset)).await, Some(Readiness::Ready { .. })));
    assert!(matches!(within("cli look", world.agents.look(&cli)).await, Some(Readiness::Ready { .. })));
    let first_bucket_of_the_last_group = |report: &Value| report["groups"].as_array().and_then(|groups| groups.last()).map(|group| group["buckets"][0].clone());

    assert!(!world.agents.usage_in_use(&cli) && !world.agents.usage_in_use(&world.preset), "no session of either runs");
    assert_eq!(within("no server", world.agents.usage(&world.preset)).await, None, "no server serves a session: none is started");
    within("the CLI's report", world.agents.usage(&cli)).await.expect("a ready CLI is asked").expect("the report");
    assert_eq!((world.logged("usage"), world.logged("usage prompt")), (1, 0), "{:?}", world.log());

    let _session = within("the session", world.agents.session(&thread(), &world.preset, world.cwd(), None, None)).await.expect("the server's session");
    assert!(world.agents.usage_in_use(&world.preset) && !world.agents.usage_in_use(&cli), "the server's session moves its own quota alone");
    for _ in 0..2 {
        let report = within("the server's answer", world.agents.usage(&world.preset)).await.expect("the server is asked").expect("the report");
        let weekly = first_bucket_of_the_last_group(&report).expect("the other models' weekly limit");
        assert_eq!((&weekly["id"], &weekly["remaining_fraction"], &weekly["reset_time"]), (&json!("3p-weekly"), &json!(0.65), &json!("2026-12-03T09:34:00Z")));
    }
    let report = within("the CLI's report", world.agents.usage(&cli)).await.expect("a ready CLI is asked").expect("the report");
    assert_eq!(first_bucket_of_the_last_group(&report).map(|bucket| bucket["id"].clone()), Some(json!("gemini-weekly")), "the CLI's own report: {report}");
    assert_eq!((world.logged("usage"), world.logged("usage prompt")), (2, 2), "{:?}", world.log());
    assert_eq!(world.logged("session/new"), 3, "the CLI's check, the thread's session and one for the quota: {:?}", world.log());
}

/// The official server closes no session, so it takes no new one once a session left it: the quota is still its answer
/// on the session kept for it, with no run of the CLI. That session ends with the server's last other session, so the
/// server exits as it would with no quota read of it.
#[tokio::test]
async fn the_quota_session_is_asked_after_a_session_left_and_ends_with_the_servers_last() {
    let world = World::of(&["antigravity", "antigravity-cli"], &[], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    let cli = world.agents.presets().iter().find(|p| p.id == "antigravity-cli").expect("cli preset").clone();
    assert!(matches!(within("official look", world.agents.look(&world.preset)).await, Some(Readiness::Ready { .. })));
    assert!(matches!(within("cli look", world.agents.look(&cli)).await, Some(Readiness::Ready { .. })));
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    world.answer_in(&a, &world.cwd(), "whoami").await;
    world.answer_in(&b, &world.cwd(), "whoami").await;
    let server = world.agents.running(&a).expect("a's agent").connection.clone();
    within("the server's answer", world.agents.usage(&world.preset)).await.expect("the server is asked").expect("the report");

    world.agents.release(&b);
    within("the server's answer", world.agents.usage(&world.preset)).await.expect("the server is asked").expect("the report");
    assert_eq!((world.logged("usage"), world.logged("usage prompt")), (0, 2), "the CLI's report was not run: {:?}", world.log());

    // A session after the leave opens on a new server and leaves again: A's server is asked on, on the same session.
    let c = ThreadId::from("sess_c");
    world.answer_in(&c, &world.cwd(), "whoami").await;
    let opened = world.logged("session/new");
    within("the server's answer", world.agents.usage(&world.preset)).await.expect("the server is asked").expect("the report");
    let server2 = world.agents.running(&c).expect("c's agent").connection.clone();
    world.agents.release(&c);
    within("the second server's exit", server2.exited().cancelled()).await;
    within("the server's answer", world.agents.usage(&world.preset)).await.expect("the server is asked").expect("the report");
    assert_eq!((world.logged("usage"), world.logged("usage prompt"), world.logged("session/new")), (0, 4, opened), "{:?}", world.log());

    world.agents.release(&a);
    within("the server's exit", server.exited().cancelled()).await;
}

/// A server that does not list the command is never sent its text, which its model would be handed: the official
/// server's quota cannot be read, and the CLI's report, another sign-in's, does not stand in for it. As shipped, each read
/// tries a server of its own; shared, the server is tried once.
#[tokio::test]
async fn a_server_that_lists_no_usage_command_is_not_asked_the_quota() {
    for shared in [false, true] {
        let world = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_NO_USAGE_COMMAND", "1")], |preset, _| {
            if shared {
                preset.scope = mixdog_acp::preset::ProcessScope::Shared;
            }
        });
        let cli = world.agents.presets().iter().find(|p| p.id == "antigravity-cli").expect("cli preset").clone();
        assert!(matches!(within("official look", world.agents.look(&world.preset)).await, Some(Readiness::Ready { .. })));
        assert!(matches!(within("cli look", world.agents.look(&cli)).await, Some(Readiness::Ready { .. })));
        let _session = within("the session", world.agents.session(&thread(), &world.preset, world.cwd(), None, None)).await.expect("the server's session");
        let opened = world.logged("session/new");
        for _ in 0..2 {
            assert_eq!(within("the report", world.agents.usage(&world.preset)).await, None);
        }
        assert_eq!((world.logged("usage"), world.logged("usage prompt"), world.logged("session/prompt")), (0, 0, 0), "{:?}", world.log());
        assert_eq!(world.logged("session/new"), opened + if shared { 1 } else { 2 }, "{:?}", world.log());
    }
}

/// A sign-in page that sends the browser back to the official server's loopback listener can be finished from a browser
/// on another machine: the address it ended on, pasted, reaches the listener with the page's own state, and one of
/// another sign-in is refused. The server runs with a browser of its own that takes the page and opens nothing.
#[tokio::test]
async fn an_official_sign_in_finished_on_another_machine_delivers_the_pasted_address_to_the_servers_listener() {
    use mixdog_core_api::domain::login::LoginError;
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.expect("a local listener");
    let port = listener.local_addr().expect("its address").port();
    let page = format!("https://accounts.google.com/o/oauth2/v2/auth?client_id=c&redirect_uri=http%3A%2F%2F127.0.0.1%3A{port}%2Foauth2callback&state=st-1");
    let world = World::official(&[("FAKE_AGENT_AUTH_PAGE", &page), ("FAKE_AGENT_AUTH_UNTIL", "signed-in-on-the-page")]);
    let signed_in = world.dir.path().join("signed-in-on-the-page");
    // The server's listener: the address it is asked for signs the user in.
    let listened = tokio::spawn(async move {
        let (mut connection, _) = listener.accept().await.expect("the delivery");
        let (mut request, mut chunk) = (Vec::new(), [0_u8; 1024]);
        while !request.windows(4).any(|end| end == b"\r\n\r\n") {
            match connection.read(&mut chunk).await.expect("the request") {
                0 => break,
                read => request.extend_from_slice(&chunk[..read]),
            }
        }
        #[allow(clippy::disallowed_methods, reason = "the user signs in on the page")]
        std::fs::write(&signed_in, "").expect("the sign-in");
        connection.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.expect("the answer");
        String::from_utf8_lossy(&request).split_whitespace().nth(1).map(str::to_owned)
    });
    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    let shown = login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    assert_eq!(shown, LoginState::Authorize { url: page.clone(), manual_url: Some(page.clone()) });

    let other = login.provide(LoginInput::AuthorizationCode("http://localhost:1/oauth2callback?state=another&code=c".into())).await;
    let refused = "The address is of another sign-in. Paste the address this sign-in's page ended on.";
    assert_eq!(other, Err(LoginError::Failed(LoginFailure::Failed { code: "agentLogin".into(), message: refused.into() })));
    let pasted = "http://localhost:8085/oauth2callback?state=st-1&code=4/abc&scope=email";
    login.provide(LoginInput::AuthorizationCode(pasted.into())).await.expect("the address is delivered");
    let asked = within("the listener", listened).await.expect("the listener").expect("a request");
    let asked = url::Url::parse(&format!("http://127.0.0.1:{port}{asked}")).expect("an address");
    assert_eq!(asked.path(), "/oauth2callback");
    let query: Vec<(String, String)> = asked.query_pairs().into_owned().collect();
    assert_eq!(query, [("state".to_owned(), "st-1".to_owned()), ("code".to_owned(), "4/abc".to_owned())]);
    assert_eq!(login_state(login.as_ref(), LoginState::is_terminal).await, LoginState::Done { account: None });

    let browser = world.log().iter().find_map(|line| line.strip_prefix("official browser=").map(str::to_owned)).expect("the server's start");
    assert!(browser.contains("%s"), "the server's own browser is a command given the page: {browser:?}");
}

/// A bad pasted redirect URL or a non-2xx loopback answer submitted through `OAuthFlows::complete` ends the flow as
/// `failed` and cancels the underlying `Authenticate` login so its server process, staging home and update guard
/// (`Starting`) are released instead of blocking subsequent updates.
#[tokio::test]
async fn a_failed_pasted_redirect_through_oauth_flows_cancels_the_login_and_releases_the_update_lock() {
    use mixdog_core_api::domain::process::ProcessEvent;
    use mixdog_core_api::feed_publisher::LoginFeeds;
    use mixdog_core_api::mock::MockLimits;
    use mixdog_core_api::mock::MockScopedFeeds;
    use mixdog_core_domains::domains::ai_account::flows::DEFAULT_FLOW_TTL_MS;
    use mixdog_core_domains::domains::ai_account::flows::OAuthFlows;
    use tokio::io::AsyncReadExt;
    use tokio::io::AsyncWriteExt;

    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.expect("a loopback listener");
    let port = listener.local_addr().expect("a port").port();
    let page = format!("https://accounts.google.com/o/oauth2/auth?redirect_uri=http%3A%2F%2F127.0.0.1%3A{port}%2Foauth2callback&state=st-1");
    let world = World::official(&[("FAKE_AGENT_AUTH_PAGE", &page), ("FAKE_AGENT_AUTH_UNTIL", "signed-in-on-the-page")]);
    let flows = OAuthFlows::new(Duration::from_millis(DEFAULT_FLOW_TTL_MS), Arc::new(LoginFeeds::new(Arc::new(MockScopedFeeds::new(MockLimits::default())))));

    // Case 1: wrong-state pasted redirect URL fails in `complete`.
    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    let proc = world.processes.list().into_iter().find(|p| p.exit.is_none()).expect("the login server process");
    let mut events = world.processes.subscribe(&proc.handle, None).expect("process events");
    let started = flows.register(&world.preset.provider, login, world.agents.settle_login(&world.preset)).expect("the flow");
    let flow_id = started["flowId"].as_str().expect("flowId").to_owned();
    assert_eq!(started["manualCodeSupported"], true);

    let err = within("the wrong-state paste", flows.complete(&flow_id, "http://localhost:1/oauth2callback?state=another&code=c")).await.unwrap_err();
    assert_eq!(err.message(), "The address is of another sign-in. Paste the address this sign-in's page ended on.");
    assert_eq!(flows.status(&flow_id).expect("status")["state"], "failed");
    within("the cancelled login server's exit", async {
        while let Some(event) = events.next().await {
            if matches!(event, ProcessEvent::Exited { .. }) {
                break;
            }
        }
    })
    .await;
    within("the staging home's removal", async {
        while !staging_homes(&world).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;

    // `_held: Starting` must have dropped so an update can acquire `begin_update`.
    let builds = builds_of(&world);
    world.registry.offer("1.5.3", ARCHIVE);
    within("the update after failed paste", world.agents.install()).await.expect("the update");
    assert_eq!(read_json(&builds.join("installed.json"))["version"], "1.5.3");

    // Case 2: non-2xx loopback delivery also cancels and releases the login session cleanly.
    let refused = tokio::spawn(async move {
        let (mut connection, _) = listener.accept().await.expect("the delivery");
        let (mut request, mut chunk) = (Vec::new(), [0_u8; 512]);
        while !request.windows(4).any(|end| end == b"\r\n\r\n") {
            match connection.read(&mut chunk).await.expect("the request") {
                0 => break,
                read => request.extend_from_slice(&chunk[..read]),
            }
        }
        connection.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await.expect("the answer");
    });
    let login = within("the second sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    let proc = world.processes.list().into_iter().find(|p| p.exit.is_none()).expect("the second login server process");
    let mut events = world.processes.subscribe(&proc.handle, None).expect("process events");
    let started = flows.register(&world.preset.provider, login, world.agents.settle_login(&world.preset)).expect("the flow");
    let flow_id = started["flowId"].as_str().expect("flowId").to_owned();

    let err = within("the 400 loopback paste", flows.complete(&flow_id, "http://localhost:8085/oauth2callback?state=st-1&code=4/abc")).await.unwrap_err();
    assert!(err.message().contains("HTTP 400"), "unexpected error: {}", err.message());
    assert_eq!(flows.status(&flow_id).expect("status")["state"], "failed");
    within("the listener", refused).await.expect("the listener");
    within("the second cancelled login server's exit", async {
        while let Some(event) = events.next().await {
            if matches!(event, ProcessEvent::Exited { .. }) {
                break;
            }
        }
    })
    .await;
    within("the second staging home's removal", async {
        while !staging_homes(&world).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;

    world.registry.offer("1.5.4", ARCHIVE);
    within("the update after 400 loopback", world.agents.install()).await.expect("the update");
    assert_eq!(read_json(&builds.join("installed.json"))["version"], "1.5.4");
    flows.cancel_all();
}

/// Where the registry's build does not run (an Intel Mac) the official server is unsupported: nothing is installed or
/// started, and no other build stands in for it.
#[tokio::test]
async fn an_official_server_that_does_not_run_on_this_system_is_unsupported_and_never_installed() {
    let world = World::of(&["antigravity"], &[], |preset, _| {
        if let Distribution::Registry { supported, .. } = &mut preset.distribution {
            *supported = false;
        }
    });
    world.registry.offer("1.5.2", ARCHIVE);
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["canInstall"]), (&json!("unsupported"), &json!(false)), "{agent}");
    within("the install", world.agents.install()).await.expect("nothing to install");
    let refused = within("the refusal", world.agents.session(&thread(), &world.preset, world.cwd(), None, None)).await.err();
    assert_eq!(refused, Some(Refusal::NotReady(Readiness::Unsupported)));
    assert!(world.registry.downloads().is_empty() && world.processes.list().is_empty(), "{:?}", world.log());
}

/// With nothing it told of itself kept, a check starts the official server in a temporary folder of its own, keeps what it
/// tells, and closes it as the end of its input closes it; the next start of the app starts nothing. A server that asks
/// for a sign-in in the browser is signed out and closed at once, and a home with no sign-in is signed out with nothing
/// started.
#[tokio::test]
async fn the_official_server_is_started_for_its_state_only_where_nothing_it_told_stands() {
    let mut world = World::official(&[("FAKE_AGENT_PLAN", "Google AI Ultra")]);
    let cache = probe_cache(world.dir.path());
    #[allow(clippy::disallowed_methods, reason = "a test forgets what the server told")]
    std::fs::remove_file(&cache).expect("the kept answers");
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["plan"]), (&json!("ready"), &json!("Google AI Ultra")), "{agent}");
    let temp = world.server_temps().pop().expect("the probe's temporary folder");
    assert!(world.processes.list().iter().all(|process| process.exit == Some(CLOSED)), "closed by the end of its input");
    assert!(!exists(&temp) && world.logged("eof") == 1, "{:?}", world.log());
    let kept = read_json(&cache);
    assert_eq!((&kept["antigravity"]["version"], &kept["antigravity"]["plan"]), (&json!("1.5.2"), &json!("Google AI Ultra")), "{kept}");

    world.restart();
    assert_eq!(world.checked().await["state"], "ready");
    assert_eq!(world.logged("start acp"), 1, "the app's start starts no server");

    #[allow(clippy::disallowed_methods, reason = "a test leaves a credential the server no longer takes")]
    {
        std::fs::write(home_of(world.dir.path(), "antigravity").join("antigravity-acp").join("acp_token.json"), "expired").expect("the credential");
        std::fs::remove_file(&cache).expect("the kept answers");
    }
    world.restart();
    assert_eq!(world.checked().await["state"], "signedOut");
    assert_eq!(world.logged("browser sign-in"), 1);
    assert!(world.processes.list().iter().all(|process| process.exit.is_some()), "{:?}", world.log());
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));

    #[allow(clippy::disallowed_methods, reason = "a test signs the home out")]
    std::fs::remove_file(home_of(world.dir.path(), "antigravity").join("antigravity-acp").join("acp_token.json")).expect("the credential");
    world.restart();
    assert_eq!(world.checked().await["state"], "signedOut");
    assert_eq!(world.logged("start acp"), 2, "a home with no sign-in starts nothing");
}

/// The official sign-in asks `authenticate` of a server of its own in a staging home and shows the page it names, with
/// no form for a code. Its success moves the sign-in into the agent's home and closes the running server, which holds
/// the account left; the next look finds the agent ready.
#[tokio::test]
async fn an_official_sign_in_runs_in_a_staging_home_and_its_success_replaces_the_running_servers_account() {
    let models = json!([{ "modelId": "gemini-a", "name": "Gemini A" }]).to_string();
    let world = World::official(&[
        ("FAKE_AGENT_ACCOUNT", "the new account"),
        ("FAKE_AGENT_AUTH_UNTIL", "signed-in-on-the-page"),
        ("FAKE_AGENT_LINGERS", "1"),
        ("FAKE_AGENT_MODELS", &models),
    ]);
    // Short, but longer than the asserts below that look while the lingering servers still end.
    world.agents.set_server_grace(Duration::from_secs(1));
    world.answer_in(&thread(), &world.cwd(), "whoami").await;
    let server = world.agents.running(&thread()).expect("the session's agent").connection.clone();

    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    let shown = login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    assert_eq!(shown, LoginState::Authorize { url: "https://accounts.google.com/o/oauth2/auth?state=acp".into(), manual_url: None });
    assert_eq!(login.provide(LoginInput::AuthorizationCode("a code".into())).await, Err(mixdog_core_api::domain::login::LoginError::InputNotExpected));
    assert!(!server.exited().is_cancelled() && credential_of(&world).as_deref() == Some("token"), "nothing changes before the sign-in succeeds");
    #[allow(clippy::disallowed_methods, reason = "the user signs in on the page")]
    std::fs::write(world.dir.path().join("signed-in-on-the-page"), "").expect("the sign-in");
    assert_eq!(login_state(login.as_ref(), LoginState::is_terminal).await, LoginState::Done { account: None });

    // Told done once the sign-in is the agent's: the sign-in's server, which lingers after its input ends, is still to end.
    assert_eq!(credential_of(&world).as_deref(), Some("the new account"));
    let staged =
        world.log().iter().find_map(|line| line.strip_prefix("authenticate oauth-personal GEMINI_HOME=").map(std::path::PathBuf::from)).expect("the sign-in");
    assert_ne!(staged, home_of(world.dir.path(), "antigravity"));
    assert!(exists(&staged), "the staging home goes after the sign-in's server ended");
    // The server of the account left takes no session from here and is closed.
    assert!(world.agents.running(&thread()).is_none());
    within("the old server's exit", server.exited().cancelled()).await;
    within("the staging home's removal", async {
        while !staging_homes(&world).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;

    assert_eq!(within("the sign-in's settle", (world.agents.settle_login(&world.preset))(true)).await, Ok(true));
    assert_eq!(world.agents.status()["agents"][0]["state"], "ready");
}

/// A signed-out official server's sign-in is done once the account is the agent's, and settles only once its server,
/// signed in already, told the plan and the Gemini models in a session it opens (#423): the agent is ready with them as
/// soon as the sign-in settles, and the sign-in's server is the only one started.
#[tokio::test]
async fn an_official_sign_in_settles_once_its_own_server_told_the_models_and_plan() {
    let models = json!([{ "modelId": "gemini-a", "name": "Gemini A" }]).to_string();
    let world = World::official(&[
        ("FAKE_AGENT_PLAN", "Google AI Ultra"),
        ("FAKE_AGENT_MODELS", &models),
        ("FAKE_AGENT_AUTH_UNTIL", "signed-in-on-the-page"),
        ("FAKE_AGENT_NEW_UNTIL", "session-opens"),
    ]);
    #[allow(clippy::disallowed_methods, reason = "the agent was never signed in")]
    {
        std::fs::remove_dir_all(home_of(world.dir.path(), "antigravity").join("antigravity-acp")).expect("the home's sign-in");
        std::fs::remove_file(probe_cache(world.dir.path())).expect("what it told");
    }
    assert_eq!(world.checked().await["state"], "signedOut");

    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    #[allow(clippy::disallowed_methods, reason = "the user signs in on the page")]
    std::fs::write(world.dir.path().join("signed-in-on-the-page"), "").expect("the sign-in");
    // Done as the sign-in became the agent's: its server is asked for a session, whose answer the settle waits for.
    assert_eq!(login_state(login.as_ref(), LoginState::is_terminal).await, LoginState::Done { account: None });
    assert!(credential_of(&world).is_some(), "the sign-in is the agent's");
    let settle = (world.agents.settle_login(&world.preset))(true);
    tokio::pin!(settle);
    world.logs("session/new").await;
    tokio::select! {
        biased;
        settled = &mut settle => panic!("settled before the sign-in's server told the models: {settled:?}"),
        () = std::future::ready(()) => {}
    }
    #[allow(clippy::disallowed_methods, reason = "the server opens its session")]
    std::fs::write(world.dir.path().join("session-opens"), "").expect("the session");
    assert_eq!(within("the sign-in's settle", settle).await, Ok(true));

    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!(
        (&agent["state"], &agent["plan"], &agent["models"]),
        (&json!("ready"), &json!("Google AI Ultra"), &json!([{ "id": "gemini-a", "name": "Gemini A" }])),
        "{agent}"
    );
    assert_eq!(read_json(&probe_cache(world.dir.path()))["antigravity"]["plan"], "Google AI Ultra");
    within("the staging home's removal", async {
        while !staging_homes(&world).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert_eq!(world.logged("start acp"), 1, "only the sign-in's server: {:?}", world.log());
}

/// An official sign-in whose server opens a session but lists no model fails at its settle, saying so (#423): the
/// agent's connect does not go on to the CLI's step as if the Gemini models were there.
#[tokio::test]
async fn an_official_sign_in_whose_server_lists_no_model_fails_saying_so() {
    let world = World::official(&[("FAKE_AGENT_MODELS", "[]"), ("FAKE_AGENT_AUTH_UNTIL", "signed-in-on-the-page")]);
    #[allow(clippy::disallowed_methods, reason = "the agent was never signed in")]
    {
        std::fs::remove_dir_all(home_of(world.dir.path(), "antigravity").join("antigravity-acp")).expect("the home's sign-in");
        std::fs::remove_file(probe_cache(world.dir.path())).expect("what it told");
    }
    assert_eq!(world.checked().await["state"], "signedOut");
    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    #[allow(clippy::disallowed_methods, reason = "the user signs in on the page")]
    std::fs::write(world.dir.path().join("signed-in-on-the-page"), "").expect("the sign-in");
    assert_eq!(login_state(login.as_ref(), LoginState::is_terminal).await, LoginState::Done { account: None });
    let settled = within("the sign-in's settle", (world.agents.settle_login(&world.preset))(true)).await;
    assert_eq!(settled, Err("Antigravity is signed in, but it reported no models to run.".to_owned()));
}

/// An official server's answer that lists no Gemini model (only the CLI's models) is neither kept nor taken for one
/// kept (#423): each check asks the server again, so a Check again after the account changed finds what it lists then.
#[tokio::test]
async fn an_official_answer_listing_no_model_it_runs_is_not_reused_and_each_check_asks_again() {
    let models = json!([{ "modelId": "claude-opus-5-5", "name": "Claude Opus 5.5" }]).to_string();
    // What the server told when it last ran lists only that model.
    let world = World::official(&[("FAKE_AGENT_MODELS", &models)]);
    for checks in 1..=2 {
        let agent = world.checked().await;
        assert_eq!((&agent["state"], &agent["models"]), (&json!("ready"), &json!([])), "{agent}");
        assert_eq!(world.logged("start acp"), checks, "check {checks} asked the server: {:?}", world.log());
    }
}

/// A cancelled or failed official sign-in leaves the agent's home and its running server as they were, and its staging
/// home goes.
#[tokio::test]
async fn a_cancelled_or_failed_official_sign_in_leaves_the_agents_home_and_server_as_they_were() {
    let world = World::official(&[("FAKE_AGENT_AUTH_HANGS", "1")]);
    world.answer_in(&thread(), &world.cwd(), "whoami").await;
    let server = world.agents.running(&thread()).expect("the session's agent").connection.clone();
    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    login.cancel();
    assert_eq!(login_state(login.as_ref(), LoginState::is_terminal).await, LoginState::Cancelled);
    within("the staging home's removal", async {
        while !staging_homes(&world).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(!server.exited().is_cancelled() && world.agents.running(&thread()).is_some());
    assert_eq!(credential_of(&world).as_deref(), Some("token"));

    let failing = World::official(&[("FAKE_AGENT_AUTH_FAILS", "the browser was closed")]);
    let login = within("the sign-in's start", failing.agents.begin_login(&failing.preset)).await.expect("the sign-in starts");
    let ended = login_state(login.as_ref(), LoginState::is_terminal).await;
    assert_eq!(ended, LoginState::Failed(LoginFailure::Failed { code: "agentLogin".into(), message: "the browser was closed".into() }));
    within("the staging home's removal", async {
        while !staging_homes(&failing).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert_eq!(credential_of(&failing).as_deref(), Some("token"));
}

/// The official server is signed out with `logout` on its running server, which is then closed, or on one started for it
/// in a temporary folder of its own; its sign-in leaves its home and what it told of the account is forgotten. Only the
/// CLI's sign-out is the vendor's sign-in outside Mixdog, and only the official server opens its page itself.
#[tokio::test]
async fn the_official_server_signs_out_with_logout_on_its_running_server_or_a_short_lived_one() {
    let world = World::official(&[]);
    assert_eq!(world.checked().await["canSignOut"], true);
    world.answer_in(&thread(), &world.cwd(), "whoami").await;
    let server = world.agents.running(&thread()).expect("the session's agent").connection.clone();
    assert_eq!(within("the sign-out", world.agents.sign_out(&world.preset)).await, Ok(()));
    assert_eq!((world.logged("logout"), world.logged("start acp")), (1, 1), "{:?}", world.log());
    assert_eq!(world.exit_of(server.handle()), Some(CLOSED));
    assert_eq!(credential_of(&world), None);
    assert!(read_json(&probe_cache(world.dir.path())).get("antigravity").is_none());
    assert_eq!(world.agents.status()["agents"][0]["state"], "signedOut");

    let idle = World::official(&[]);
    assert_eq!(idle.checked().await["state"], "ready");
    assert_eq!(within("the sign-out", idle.agents.sign_out(&idle.preset)).await, Ok(()));
    assert_eq!((idle.logged("logout"), idle.server_temps().len()), (1, 1), "{:?}", idle.log());
    assert!(idle.processes.list().iter().all(|process| process.exit == Some(CLOSED)));
    assert!(idle.server_temps().iter().all(|temp| !exists(temp)));
    assert_eq!(idle.agents.status()["agents"][0]["state"], "signedOut");

    let both = World::of(&["antigravity", "antigravity-cli"], &[], |_, _| {});
    both.checked().await;
    within("the CLI's check", both.agents.look(&both.presets[1])).await;
    let status = both.agents.status();
    let flags = |agent: &Value| (agent["loginOpensBrowser"].clone(), agent["sharesExternalSignIn"].clone());
    assert_eq!(
        (flags(&status["agents"][0]), flags(&status["agents"][1])),
        ((json!(false), json!(false)), (json!(cfg!(windows) || cfg!(target_os = "macos")), json!(true)))
    );
}

/// A sign-out asked while one of the same agent is under way (a second window, a second press) is refused at once: the
/// server is asked to log out once, and the sign-out under way ends as it would alone.
#[tokio::test]
async fn a_sign_out_asked_while_one_is_under_way_is_refused_and_the_server_logs_out_once() {
    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");

    let (first, second) = within("both sign-outs", async { tokio::join!(world.agents.sign_out(&world.preset), world.agents.sign_out(&world.preset)) }).await;

    assert_eq!(first, Ok(()));
    assert_eq!(second, Err("Antigravity is already signing out.".to_owned()));
    assert_eq!(world.logged("logout"), 1, "{:?}", world.log());
    assert_eq!(world.agents.status()["agents"][0]["state"], "signedOut");
}

/// The app's stop waits for a server whose retirement began before it, closed by the end of its input with nothing it
/// unpacked left, and no server starts once the stop began.
#[tokio::test]
async fn the_apps_stop_waits_for_a_retiring_server_and_no_server_starts_after_it() {
    let world = World::official_shared(&[]);
    let keeper = ThreadId::from("sess_keeper");
    world.answer_in(&keeper, &world.cwd(), "whoami").await;
    let server = world.agents.running(&keeper).expect("the keeper's agent").connection.clone();
    for n in 0..4 {
        let thread = ThreadId::from(format!("sess_{n}"));
        world.answer_in(&thread, &world.cwd(), "whoami").await;
        world.agents.release(&thread);
    }
    let temp = world.server_temps().pop().expect("the server's temporary folder");
    // The last session leaves it: its retirement begins in a task of its own.
    world.agents.release(&keeper);
    within("the stop", world.agents.shutdown()).await;
    assert_eq!(world.exit_of(server.handle()), Some(CLOSED));
    assert!(!exists(&temp), "{temp:?}");

    let started = world.server_temps().len();
    let late = within("a start after the stop", world.agents.session(&ThreadId::from("sess_late"), &world.preset, world.cwd(), None, None)).await;
    assert!(matches!(late, Err(Refusal::Closed)));
    assert_eq!(world.server_temps().len(), started, "{:?}", world.log());
    assert!(world.server_temps().iter().all(|temp| !exists(temp)), "{:?}", world.log());
}

/// A route that leaves the official preset while a turn runs (the switch takes effect at the next turn) does not cut the
/// turn off: the session ends once the turn is over. A session taken off the server with its prompt open has that prompt
/// cancelled there.
#[tokio::test]
async fn a_route_switch_during_a_turn_ends_the_session_after_it_and_a_detached_prompt_is_cancelled() {
    let world = World::of(&["antigravity", "antigravity-cli"], &[], |_, _| {});
    let writer = AgentRouteWriter { inner: Arc::new(Routes::default()), agents: world.agents.clone() };
    let route = json!({ "provider": "acp-antigravity-cli", "model": "claude-opus-5-5" }).as_object().cloned().expect("a route");
    let (working, stop) = (Surface::default(), CancellationToken::new());
    let thread = thread();
    let hanging = world.prompt(&thread, &working, "hang", None, stop.clone());
    let switch = async {
        working.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        writer.set_route_state(&thread, route.clone());
        let session = world.agents.running(&thread).expect("the session stays for its turn");
        assert!(!session.gone().is_cancelled());
        stop.cancel();
        session
    };
    let (end, session) = within("the turn", async { tokio::join!(hanging, switch) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    within("the session's end", session.gone().cancelled()).await;

    // On a shared server that supports `session/close`, a session that stays keeps it running while B's session is
    // taken off it mid-prompt.
    let shared = World::build(&[], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    let (keeper, other) = (ThreadId::from("sess_keeper"), ThreadId::from("sess_b"));
    assert!(shared.answer_in(&keeper, &shared.cwd(), "whoami").await.starts_with("session=sess-1"));
    let surface = Surface::default();
    let cwd = shared.cwd();
    let hanging = shared.prompt_in(&other, &cwd, &surface, "hang", None, CancellationToken::new());
    let release = async {
        surface.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        shared.agents.release(&other);
    };
    let (end, ()) = within("the released turn", async { tokio::join!(hanging, release) }).await;
    assert!(matches!(end, TurnEnd::Failed { .. }), "{end:?}");
    // Only the official server logs a method again with its session's id; B's is the one prompt open here.
    shared.logs("session/cancel").await;
    assert!(shared.answer_in(&keeper, &shared.cwd(), "whoami").await.starts_with("session=sess-1"), "the server serves the keeper on");
}

/// A turn whose call of a Mixdog tool waits on its approval card ends at once when its session leaves the shared server:
/// the call gets its row, and nothing waits for the agent's deadline.
#[tokio::test]
async fn a_turn_whose_mixdog_call_waits_on_its_card_ends_when_its_session_leaves_the_shared_server() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    surface.0.holds_asks.store(true, Ordering::SeqCst);
    let thread = thread();
    let calling = world.prompt_with(&thread, &surface, r#"tool shell {"command":"ls"}"#, None, CancellationToken::new(), Some(tools.calls(&surface)));
    let release = async {
        while surface.0.asks.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        world.agents.release(&thread);
    };
    let (end, ()) = within("the turn's end", async { tokio::join!(calling, release) }).await;
    assert!(matches!(&end, TurnEnd::Failed { message, .. } if message == "The agent's session was closed."), "{end:?}");
    let rows = surface.rows();
    assert!(rows.iter().any(|row| row["content"] == "The agent's session ended before this call did."), "{rows:?}");
}

/// A session taken off a surviving shared server while the server's question about one of its calls is open has that
/// question answered (cancelled): the server goes on serving the others.
#[tokio::test]
async fn a_question_of_a_session_taken_off_the_shared_server_is_answered_cancelled() {
    let world = World::build(&[], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    let in_b = world.folder("b");
    assert!(world.answer_in(&b, &in_b, "whoami").await.starts_with("session=sess-1"));
    let surface = Surface::default();
    surface.0.holds_asks.store(true, Ordering::SeqCst);
    let cwd = world.cwd();
    let asking = world.prompt_in(&a, &cwd, &surface, "permission", None, CancellationToken::new());
    let release = async {
        while surface.0.asks.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        world.agents.release(&a);
    };
    let (end, ()) = within("the turn's end", async { tokio::join!(asking, release) }).await;
    assert!(matches!(end, TurnEnd::Failed { .. }), "{end:?}");
    world.logs("permission answered sess-2 cancelled").await;
    assert!(world.answer_in(&b, &in_b, "whoami").await.starts_with("session=sess-1"), "the server serves B on");
}

/// An answer given while a line of Mixdog's own still goes into the shared server's input (a prompt four times what the
/// input queue holds, of which the agent has read only the start) waits its turn behind it and goes in once the agent
/// reads on: the session it is of is not given up, and the agent gets it after that prompt.
#[tokio::test]
async fn an_answer_behind_a_line_still_going_into_the_shared_input_waits_its_turn_and_gives_no_session_up() {
    let world = World::build(&[("FAKE_AGENT_HOLD_LONG", "1")], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    let (in_a, in_b) = (world.folder("a"), world.folder("b"));
    let asking = Surface::default();
    asking.0.holds_asks.store(true, Ordering::SeqCst);
    let stop = CancellationToken::new();
    let asked = world.prompt_in(&b, &in_b, &asking, "permission", None, stop.clone());
    tokio::pin!(asked);
    within("B's card", async {
        tokio::select! {
            end = &mut asked => panic!("B's turn ended before its card: {end:?}"),
            () = asking.until_asked() => {}
        }
    })
    .await;

    let (long, prompted) = (format!("long {}", "x".repeat(4 << 20)), Surface::default());
    let prompting = world.prompt_in(&a, &in_a, &prompted, &long, None, CancellationToken::new());
    tokio::pin!(prompting);
    let reading = within("the start of A's prompt", async {
        tokio::select! {
            end = &mut prompting => panic!("A's turn ended before the agent read its prompt: {end:?}"),
            held = world.events.told("a long line arrives") => held,
        }
    })
    .await;
    // B's stop refuses its question while the rest of A's prompt still goes into the input.
    stop.cancel();
    assert_eq!(within("B's stopped turn", &mut asked).await, TurnEnd::Interrupted);

    drop(reading);
    let said = within("A's turn", &mut prompting).await;
    assert!(completed_text(&said).starts_with("session=sess-2 "), "{said:?}");
    drop(world.events.told("permission answered sess-1 cancelled").await);
    let session = world.agents.running(&b).expect("B keeps its session");
    assert!(!session.gone().is_cancelled(), "B's session was not given up");
    assert_eq!(session.connection.handle(), world.agents.running(&a).expect("A's session").connection.handle(), "both stay on the one server");
}

/// A build is not replaced while a server of it is still ending or a sign-in runs on it, and the daemon's start clears
/// away the builds that are not the installed one and the staging homes of sign-ins that did not end.
#[tokio::test]
async fn a_build_is_not_replaced_while_a_process_of_it_still_runs_and_the_start_sweeps_what_updates_left() {
    let world = World::official(&[("FAKE_AGENT_LINGERS", "1"), ("FAKE_AGENT_AUTH_HANGS", "1")]);
    // Short, but longer than the check below that runs while the lingering server still ends.
    world.agents.set_server_grace(Duration::from_secs(1));
    #[allow(clippy::disallowed_methods, reason = "the fake names the version of the build it was unpacked as")]
    std::fs::write(world.dir.path().join("version"), "1.5.3").expect("the fake's version");
    world.registry.offer("1.5.3", ARCHIVE);

    // A sign-in runs on the build.
    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    world.checked().await;
    assert!(world.registry.downloads().is_empty(), "no update under a sign-in");
    login.cancel();
    within("the sign-in's end", async {
        while !staging_homes(&world).is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;

    // A server of the build is still ending (it lingers after its input ended, until its grace is over).
    world.answer_in(&thread(), &world.cwd(), "whoami").await;
    world.agents.release_all();
    world.checked().await;
    assert!(world.registry.downloads().is_empty(), "no update under a server that is still ending");
    within("the update once nothing of the build runs", async {
        while world.registry.downloads().is_empty() {
            world.checked().await;
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await;
    assert_eq!(world.agents.status()["agents"][0]["version"], "1.5.3");

    let builds = builds_of(&world);
    let homes = world.dir.path().join("acp-agents").join("homes");
    #[allow(clippy::disallowed_methods, reason = "a test leaves what earlier runs left")]
    for left in [builds.join("1.5.1"), builds.join(".staging-left"), homes.join("antigravity.login-left")] {
        std::fs::create_dir_all(left.join("inside")).expect("a folder left behind");
    }
    within("the sweep", world.agents.sweep_leftovers()).await;
    assert!(!exists(&builds.join("1.5.1")) && !exists(&builds.join(".staging-left")) && !exists(&homes.join("antigravity.login-left")));
    assert!(exists(&builds.join("1.5.3")) && exists(&homes.join("antigravity")), "the installed build and the agent's home stay");
}

/// A turn that finds the official server signed out forgets what it told of itself on disk too: the next start of the app
/// does not read it ready from what it told before, and starts it to learn its state.
#[tokio::test]
async fn a_turn_that_finds_the_official_server_signed_out_forgets_what_it_told_across_a_restart() {
    let mut world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let home = home_of(world.dir.path(), "antigravity").join("antigravity-acp");
    #[allow(clippy::disallowed_methods, reason = "the server's sign-in is gone, as the user left it outside the app")]
    std::fs::remove_dir_all(&home).expect("the home's sign-in");
    let end = world.ask(&Surface::default(), "hello", Turns::default()).await;
    assert!(matches!(end, TurnEnd::Failed { code: Some(-32000), .. }), "{end:?}");
    assert!(read_json(&probe_cache(world.dir.path())).get("antigravity").is_none());

    sign_in_home(world.dir.path(), "antigravity");
    world.restart();
    assert_eq!(world.checked().await["state"], "ready");
    assert_eq!(world.logged("start acp"), 2, "the turn's server, then a start to learn its state: {:?}", world.log());
}

/// The app's stop while the shared server starts: the opens waiting for it end at once, it is closed, and the stop waits
/// for it.
#[tokio::test]
async fn the_apps_stop_during_a_servers_start_refuses_its_waiters_and_waits_for_it() {
    let world = World::official_shared(&[("FAKE_AGENT_SLOW_START", "1500")]);
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    let opens = async {
        tokio::join!(world.agents.session(&a, &world.preset, world.cwd(), None, None), world.agents.session(&b, &world.preset, world.cwd(), None, None))
    };
    let stop = async {
        world.logs("start acp").await;
        world.agents.shutdown().await;
    };
    let ((opened_a, opened_b), ()) = within("the opens and the stop", async { tokio::join!(opens, stop) }).await;
    assert!(matches!(opened_a, Err(Refusal::Closed)) && matches!(opened_b, Err(Refusal::Closed)));
    assert!(world.processes.list().iter().all(|process| process.exit == Some(CLOSED)), "{:?}", world.log());
    assert_eq!(world.logged("start acp"), 1);
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));
}

/// A sign-in that hands over while the shared server still starts takes that server out of use: the open that waited for
/// it opens on a new server, not on the one of the account left.
#[tokio::test]
async fn an_open_waiting_for_a_server_retired_by_a_sign_in_opens_on_a_new_server() {
    let world = World::official_shared(&[
        ("FAKE_AGENT_SLOW_START", "1500"),
        ("FAKE_AGENT_ACCOUNT", "the new account"),
        ("FAKE_AGENT_AUTH_UNTIL", "signed-in-on-the-page"),
    ]);
    let login = within("the sign-in's start", world.agents.begin_login(&world.preset)).await.expect("the sign-in starts");
    login_state(login.as_ref(), |state| matches!(state, LoginState::Authorize { .. })).await;
    let thread = thread();
    let opening = world.agents.session(&thread, &world.preset, world.cwd(), None, None);
    let hand_over = async {
        within("the server's start", async {
            while world.logged("start acp") < 2 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        #[allow(clippy::disallowed_methods, reason = "the user signs in on the page")]
        std::fs::write(world.dir.path().join("signed-in-on-the-page"), "").expect("the sign-in");
        login_state(login.as_ref(), LoginState::is_terminal).await
    };
    let (opened, signed_in) = within("the open and the sign-in", async { tokio::join!(opening, hand_over) }).await;
    assert_eq!(signed_in, LoginState::Done { account: None });
    let session = opened.unwrap_or_else(|refusal| panic!("the open is refused: {refusal:?}"));
    assert!(!session.connection.exited().is_cancelled());
    assert_eq!(world.logged("start acp"), 3, "the sign-in's server, the server retired while it started, a new one: {:?}", world.log());
}

/// A turn waiting on an approval card ends when its session leaves the shared server, instead of waiting on the card.
#[tokio::test]
async fn a_turn_waiting_on_an_approval_card_ends_when_its_session_leaves_the_shared_server() {
    let world = World::official(&[]);
    let surface = Surface::default();
    surface.0.holds_asks.store(true, Ordering::SeqCst);
    let thread = thread();
    let asking = world.prompt(&thread, &surface, "permission", None, CancellationToken::new());
    let release = async {
        while surface.0.asks.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        world.agents.release(&thread);
    };
    let (end, ()) = within("the turn's end", async { tokio::join!(asking, release) }).await;
    assert!(matches!(&end, TurnEnd::Failed { message, .. } if message == "The agent's session was closed."), "{end:?}");
}

/// Stopping a turn whose ACP agent never answers `session/cancel` ends the turn promptly and lets the next turn
/// recover after a bounded grace on both per-session (`antigravity-cli`) and shared-server (`antigravity`) agents,
/// leaving other threads on the shared server untouched.
#[tokio::test]
async fn unanswered_session_cancel_ends_turn_promptly_and_recovers_next_turn() {
    let per_session = World::new(&[("FAKE_AGENT_SILENT_CANCEL", "1")]);
    per_session.agents.set_cancel_close_grace(Duration::from_millis(150));
    let end = per_session.hang_until_stopped(&Surface::default()).await;
    assert_eq!(end, TurnEnd::Interrupted);
    let stuck = per_session.agents.running(&thread()).expect("stuck session").connection.handle().clone();
    let recovered = within("per-session recovery", per_session.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert!(completed_text(&recovered).starts_with("session=sess-1"), "{recovered:?}");
    let fresh = per_session.agents.running(&thread()).expect("fresh session").connection.handle().clone();
    assert_ne!(fresh, stuck, "stuck child process replaced after cancel grace");
    // Three processes ran in ACP mode: the CLI readiness check, the stuck session, and its replacement.
    assert_eq!(per_session.logged("start acp"), 3, "stuck child process replaced after cancel grace: {:?}", per_session.log());

    let shared = World::build(&[("FAKE_AGENT_SILENT_CANCEL", "1")], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    shared.agents.set_cancel_close_grace(Duration::from_millis(150));
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    let cwd = shared.cwd();
    assert!(shared.answer_in(&b, &cwd, "whoami").await.starts_with("session=sess-1"));

    let (working, stop) = (Surface::default(), CancellationToken::new());
    let hanging = shared.prompt_in(&a, &cwd, &working, "hang", None, stop.clone());
    let cancel_a = async {
        working.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        stop.cancel();
    };
    let (ended, ()) = within("shared cancel", async { tokio::join!(hanging, cancel_a) }).await;
    assert_eq!(ended, TurnEnd::Interrupted);

    // Passing the stuck session id as stored must still open a fresh session on the shared server instead of hanging
    // or reattaching to the unanswered prompt, while thread B keeps its session on the same server.
    let recovered_a = within("shared recovery", shared.prompt_in(&a, &cwd, &Surface::default(), "whoami", Some("sess-2"), CancellationToken::new())).await;
    let text_a = completed_text(&recovered_a);
    assert!(text_a.starts_with("session=sess-3 resumed=false"), "{text_a:?}");
    assert!(shared.answer_in(&b, &cwd, "whoami").await.starts_with("session=sess-1"));
    assert_eq!(shared.logged("start acp"), 2, "probe plus one shared server kept alive for thread B: {:?}", shared.log());
}

/// On a shared server, dropping a stuck cancelled session after `cancel_close_grace` and stopping during post-open
/// `hand_over()` invalidates `SESSION_KEY` in the header and prevents the next turn from reattaching to the stuck session.
#[tokio::test]
async fn shared_server_invalidates_stored_session_key_on_cancel_grace_and_post_open_stop() {
    let world = World::build(&[("FAKE_AGENT_SILENT_CANCEL", "1")], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    world.agents.set_cancel_close_grace(Duration::from_millis(150));
    let other = ThreadId::from("sess_b");
    let cwd = world.cwd();
    assert!(world.answer_in(&other, &cwd, "whoami").await.starts_with("session=sess-1"));

    // Thread's turn hangs and is stopped while the agent ignores `session/cancel` (stuck on sess-2).
    let (working, stop) = (Surface::default(), CancellationToken::new());
    let hanging = world.serve_with(&working, json!({ "role": "user", "content": "hang" }), None, Some("RULES"), "default", stop.clone(), Turns::default());
    let cancel_turn = async {
        working.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        stop.cancel();
    };
    let (ended, ()) = within("shared hang cancel", async { tokio::join!(hanging, cancel_turn) }).await;
    assert_eq!(ended, TurnEnd::Interrupted);

    // Next turn drops stuck sess-2 after grace, opens a fresh session, and is stopped during hand_over() before
    // `SESSION_KEY` can be updated: `SESSION_KEY` must be unset in the header.
    let stop_handover = CancellationToken::new();
    let surface = Surface::default();
    let interrupted = within(
        "post-open hand_over stop",
        world.serve_with(
            &surface,
            json!({ "role": "user", "content": "whoami" }),
            Some(held("sess-2")),
            Some("RULES"),
            "default",
            stop_handover.clone(),
            Turns { stops_summary: Some(stop_handover), ..Turns::default() },
        ),
    )
    .await;
    assert_eq!(interrupted, TurnEnd::Interrupted);
    let unset_session = surface.events().into_iter().any(|event| matches!(event, Event::Header(change) if change.unset.iter().any(|k| k == SESSION_KEY)));
    assert!(unset_session, "expected SESSION_KEY unset header change, got {:?}", surface.events());

    // Even if a subsequent turn still supplies stale `sess-2`, the abandoned session is skipped and a fresh session opens.
    let recovered = within(
        "fresh session after abandoned sess-2",
        world.serve_with(
            &Surface::default(),
            json!({ "role": "user", "content": "whoami" }),
            Some(held("sess-2")),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            Turns::default(),
        ),
    )
    .await;
    let text = completed_text(&recovered);
    assert!(text.contains("resumed=false"), "must not reattach to abandoned sess-2: {text:?}");
    assert!(!text.contains("session=sess-2"), "must not reuse sess-2: {text:?}");
    assert!(world.answer_in(&other, &cwd, "whoami").await.starts_with("session=sess-1"));
}

/// When a shared server wedges (ignores `session/cancel`), recovery immediately unsets the abandoned `SESSION_KEY` header
/// before blocking on `session/new`, retires the wedged server once the abandoned session leaves it, and recovers on a
/// fresh shared server whose `session/new` is answered however long it takes.
#[tokio::test]
async fn wedged_shared_server_unsets_abandoned_header_promptly_and_recovers_past_stalled_session_new() {
    let world = World::official_shared(&[("FAKE_AGENT_SILENT_CANCEL", "1")]);
    world.agents.set_cancel_close_grace(Duration::from_millis(100));

    // Start a hanging turn on the shared server and stop it while the server ignores `session/cancel` (sess-1 stuck).
    let (working, stop) = (Surface::default(), CancellationToken::new());
    let hanging = world.serve_with(&working, json!({ "role": "user", "content": "hang" }), None, Some("RULES"), "default", stop.clone(), Turns::default());
    let cancel_turn = async {
        working.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        stop.cancel();
    };
    let (ended, ()) = within("shared hang cancel", async { tokio::join!(hanging, cancel_turn) }).await;
    assert_eq!(ended, TurnEnd::Interrupted);

    let wedged_session = world.agents.running(&thread()).expect("stuck session");
    let wedged_conn = wedged_session.connection.clone();
    let wedged_handle = wedged_conn.handle().clone();

    // Wedge `session/new` on the existing shared server using the dynamic `fake-agent.env` gate file.
    let env_path = world.dir.path().join("fake-agent.env");
    let gate_file = world.dir.path().join("unblock-new");
    #[allow(clippy::disallowed_methods, reason = "test updates fake-agent.env to stall session/new on the wedged server")]
    {
        let mut content = std::fs::read_to_string(&env_path).expect("read fake-agent.env");
        content.push_str(&format!("\nFAKE_AGENT_NEW_UNTIL={}\n", gate_file.display()));
        std::fs::write(&env_path, content).expect("write fake-agent.env");
    }

    let surface = Surface::default();
    let header_unset_while_wedged = Arc::new(AtomicBool::new(false));
    let serve_fut = world.serve_with(
        &surface,
        json!({ "role": "user", "content": "whoami" }),
        Some(held("sess-1")),
        Some("RULES"),
        "default",
        CancellationToken::new(),
        Turns::default(),
    );
    let watch_fut = {
        let surface = surface.clone();
        let wedged_conn = wedged_conn.clone();
        let header_unset_while_wedged = header_unset_while_wedged.clone();
        async move {
            // The abandoned SESSION_KEY must be unset promptly while `session/new` on the wedged server is still pending.
            surface.until(|events| events.iter().any(|event| matches!(event, Event::Header(change) if change.unset.iter().any(|k| k == SESSION_KEY)))).await;
            if !wedged_conn.exited().is_cancelled() {
                header_unset_while_wedged.store(true, Ordering::SeqCst);
            }
            // The wedged server retires once the abandoned session left it; then the fresh replacement server answers.
            wedged_conn.exited().cancelled().await;
            #[allow(clippy::disallowed_methods, reason = "test unblocks the replacement shared server")]
            std::fs::write(&gate_file, "go").expect("write gate file");
        }
    };
    let (recovered, ()) = within("wedged shared server recovery", async { tokio::join!(serve_fut, watch_fut) }).await;
    let text = completed_text(&recovered);
    assert!(header_unset_while_wedged.load(Ordering::SeqCst), "abandoned SESSION_KEY must be unset before the wedged server is retired");
    assert!(text.contains("resumed=false"), "fresh session must open after retiring wedged server: {text:?}");
    let fresh_handle = world.agents.running(&thread()).expect("fresh session").connection.handle().clone();
    assert_ne!(fresh_handle, wedged_handle, "wedged shared server must be replaced with a fresh server process");
}

/// Repeated silent cancels on a shared server with a live sibling clean up abandoned prompt ids from
/// `Connection::sent` immediately on detach instead of leaking one entry per recovery forever.
#[tokio::test]
async fn repeated_silent_cancels_on_shared_server_do_not_leak_connection_sent_ids() {
    let world = World::build(&[("FAKE_AGENT_SILENT_CANCEL", "1")], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    world.agents.set_cancel_close_grace(Duration::from_millis(60));
    let other = ThreadId::from("sess_sibling");
    let cwd = world.cwd();
    assert!(world.answer_in(&other, &cwd, "whoami").await.starts_with("session=sess-1"));
    let shared_conn = world.agents.running(&other).expect("sibling session").connection.clone();

    for round in 0..5 {
        let (working, stop) = (Surface::default(), CancellationToken::new());
        let hanging = world.serve_with(&working, json!({ "role": "user", "content": "hang" }), None, Some("RULES"), "default", stop.clone(), Turns::default());
        let cancel_turn = async {
            working.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
            stop.cancel();
        };
        let (ended, ()) = within("silent cancel round", async { tokio::join!(hanging, cancel_turn) }).await;
        assert_eq!(ended, TurnEnd::Interrupted);
        let stuck_id = world.agents.running(&thread()).expect("stuck session").session_id.clone();

        let recovered = within(
            "recovery after silent cancel",
            world.serve_with(
                &Surface::default(),
                json!({ "role": "user", "content": "whoami" }),
                Some(held(&stuck_id)),
                Some("RULES"),
                "default",
                CancellationToken::new(),
                Turns::default(),
            ),
        )
        .await;
        let _ = completed_text(&recovered);
        assert_eq!(shared_conn.sent_len(), 0, "abandoned prompt ids leaked into Connection::sent on round {round}");
    }
    assert!(world.answer_in(&other, &cwd, "whoami").await.starts_with("session=sess-1"));
    assert_eq!(shared_conn.sent_len(), 0);
}

/// When a wedged shared server is replaced by a fresh process that allocates the exact same
/// `sessionId` (`sess-1`) as the abandoned stored session and has the same prompt digest, recovery must
/// still run conversation handoff (sending the summary) and restore the cleared `SESSION_KEY` header.
#[tokio::test]
async fn replacement_shared_server_with_same_session_id_still_runs_handoff_and_restores_header() {
    let world = World::official_shared(&[("FAKE_AGENT_SILENT_CANCEL", "1")]);
    world.agents.set_cancel_close_grace(Duration::from_millis(80));

    // Turn 1 opens `sess-1` on the initial shared server and hangs until Stop (leaving `sess-1` stuck).
    let (working, stop) = (Surface::default(), CancellationToken::new());
    let hanging = world.serve_with(&working, json!({ "role": "user", "content": "hang" }), None, Some("RULES"), "default", stop.clone(), Turns::default());
    let cancel_turn = async {
        working.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        stop.cancel();
    };
    let (ended, ()) = within("shared hang cancel", async { tokio::join!(hanging, cancel_turn) }).await;
    assert_eq!(ended, TurnEnd::Interrupted);

    let wedged_conn = world.agents.running(&thread()).expect("stuck session").connection.clone();
    let stored_same_prompt = Stored { session_id: "sess-1".into(), prompt: Some(mixdog_acp::session::digest("RULES")) };

    // Stall `session/new` on the wedged server until it is retired, then unblock the fresh replacement server
    // (whose first `session/new` allocates `sess-1` again!).
    let env_path = world.dir.path().join("fake-agent.env");
    let gate_file = world.dir.path().join("unblock-handoff");
    #[allow(clippy::disallowed_methods, reason = "test updates fake-agent.env to stall session/new on wedged server")]
    {
        let mut content = std::fs::read_to_string(&env_path).expect("read fake-agent.env");
        content.push_str(&format!("\nFAKE_AGENT_NEW_UNTIL={}\n", gate_file.display()));
        std::fs::write(&env_path, content).expect("write fake-agent.env");
    }

    let surface = Surface::default();
    let hand_over_calls = Arc::new(AtomicUsize::new(0));
    let serve_fut = world.serve_with(
        &surface,
        json!({ "role": "user", "content": "echo" }),
        Some(stored_same_prompt),
        Some("RULES"),
        "default",
        CancellationToken::new(),
        Turns { summary: Some(Ok("PRIOR CONVERSATION SUMMARY")), hand_over_calls: Some(hand_over_calls.clone()), ..Turns::default() },
    );
    let watch_fut = async {
        wedged_conn.exited().cancelled().await;
        #[allow(clippy::disallowed_methods, reason = "test unblocks replacement server")]
        std::fs::write(&gate_file, "go").expect("write gate file");
    };
    let (recovered, ()) = within("replacement handoff with colliding session id", async { tokio::join!(serve_fut, watch_fut) }).await;
    let text = completed_text(&recovered);

    assert_eq!(world.agents.running(&thread()).expect("replacement session").session_id, "sess-1", "replacement server reused sess-1");
    assert_eq!(hand_over_calls.load(Ordering::SeqCst), 1, "replacement server's fresh session must run conversation handoff even on colliding session_id");
    assert!(text.contains("PRIOR CONVERSATION SUMMARY"), "replacement session prompt must include conversation summary: {text:?}");

    // Verify SESSION_KEY was unset for the abandoned session and then restored on the fresh replacement session.
    let header_events: Vec<HeaderChange> = surface
        .events()
        .into_iter()
        .filter_map(|event| match event {
            Event::Header(change) => Some(change),
            _ => None,
        })
        .collect();
    let unset_pos = header_events.iter().position(|change| change.unset.iter().any(|k| k == SESSION_KEY)).expect("abandoned header unset");
    let restore_pos = header_events
        .iter()
        .rposition(|change| change.set.get(SESSION_KEY).and_then(|v| v.get("sessionId")).and_then(Value::as_str) == Some("sess-1"))
        .expect("replacement SESSION_KEY header must be restored even with identical sessionId and prompt digest");
    assert!(restore_pos > unset_pos, "restored header must follow abandoned unset: {header_events:?}");
}

/// When `session/new` opens a fresh handle with the same `sessionId` as the stored header,
/// and model selection fails before the prompt carrying the handoff is ever sent, retrying with a valid
/// model reuses the cached handle and still runs conversation handoff and restores `SESSION_KEY`
/// (clearing `handoff_pending` only once that prompt is actually sent).
#[tokio::test]
async fn reused_handle_after_failed_model_selection_still_runs_handoff_and_restores_header() {
    let world = World::of(&["antigravity"], &[("FAKE_AGENT_SILENT_CANCEL", "1")], |preset, _| {
        preset.quirks.model_scope = mixdog_acp::preset::ModelScope::ExceptPrefixes(Vec::new());
    });
    world.agents.set_cancel_close_grace(Duration::from_millis(80));

    // Turn 1: open `sess-1` on the initial shared server and leave it stuck on Stop.
    let (working, stop) = (Surface::default(), CancellationToken::new());
    let hanging = world.serve_with(&working, json!({ "role": "user", "content": "hang" }), None, Some("RULES"), "default", stop.clone(), Turns::default());
    let cancel_turn = async {
        working.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        stop.cancel();
    };
    let (ended, ()) = within("shared hang cancel", async { tokio::join!(hanging, cancel_turn) }).await;
    assert_eq!(ended, TurnEnd::Interrupted);

    let wedged_conn = world.agents.running(&thread()).expect("stuck session").connection.clone();
    let stored_same_prompt = Stored { session_id: "sess-1".into(), prompt: Some(mixdog_acp::session::digest("RULES")) };

    // Ending the abandoned session retires the wedged server; `session/new` waits until it has exited, so the fresh
    // replacement server allocates `sess-1`.
    let env_path = world.dir.path().join("fake-agent.env");
    let gate_file = world.dir.path().join("unblock-model-fail-handoff");
    #[allow(clippy::disallowed_methods, reason = "test holds session/new until the wedged server exits")]
    {
        let mut content = std::fs::read_to_string(&env_path).expect("read fake-agent.env");
        content.push_str(&format!("\nFAKE_AGENT_NEW_UNTIL={}\n", gate_file.display()));
        std::fs::write(&env_path, content).expect("write fake-agent.env");
    }

    // Turn 2: recovery opens fresh `sess-1` on the replacement server, summarizes, then fails `select_model("refused")`
    // before the prompt is ever sent, leaving the fresh handle cached in `agents.sessions`.
    let hand_over_calls = Arc::new(AtomicUsize::new(0));
    let fail_surface = Surface::default();
    let fail_fut = world.serve_with(
        &fail_surface,
        json!({ "role": "user", "content": "echo" }),
        Some(stored_same_prompt.clone()),
        Some("RULES"),
        "refused",
        CancellationToken::new(),
        Turns { summary: Some(Ok("PRIOR CONVERSATION SUMMARY")), hand_over_calls: Some(hand_over_calls.clone()), ..Turns::default() },
    );
    let watch_fut = async {
        wedged_conn.exited().cancelled().await;
        #[allow(clippy::disallowed_methods, reason = "test unblocks replacement server")]
        std::fs::write(&gate_file, "go").expect("write gate file");
    };
    let (failed, ()) = within("failed model selection on fresh replacement handle", async { tokio::join!(fail_fut, watch_fut) }).await;
    assert!(
        matches!(&failed, TurnEnd::Failed { message, .. } if message.contains("Unknown model ID: refused")),
        "refused model must fail before sending prompt: {failed:?}"
    );
    let cached = world.agents.running(&thread()).expect("fresh handle remains cached after model failure");
    assert_eq!(cached.session_id, "sess-1");
    assert!(cached.handoff_pending(), "handoff_pending must stay true when prompt was never sent");
    assert_eq!(hand_over_calls.load(Ordering::SeqCst), 1);

    // Turn 3: retry with a valid model and identical stored sessionId/prompt digest.
    // `resolve_running` reuses `cached` (`header_cleared == false`), yet `handoff_pending` is still true so handoff
    // must run, deliver the summary, restore SESSION_KEY, and clear `handoff_pending`.
    let retry_surface = Surface::default();
    let recovered = within(
        "retry after failed model selection",
        world.serve_with(
            &retry_surface,
            json!({ "role": "user", "content": "echo" }),
            Some(stored_same_prompt.clone()),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            Turns { summary: Some(Ok("PRIOR CONVERSATION SUMMARY")), hand_over_calls: Some(hand_over_calls.clone()), ..Turns::default() },
        ),
    )
    .await;
    let text = completed_text(&recovered);
    assert!(text.contains("PRIOR CONVERSATION SUMMARY"), "reused handle must still send conversation handoff: {text:?}");
    assert_eq!(hand_over_calls.load(Ordering::SeqCst), 2);
    assert!(!cached.handoff_pending(), "handoff_pending must clear once the prompt carrying handoff is sent");
    let restored = retry_surface.events().into_iter().any(|event| match event {
        Event::Header(change) => change.set.get(SESSION_KEY).and_then(|v| v.get("sessionId")).and_then(Value::as_str) == Some("sess-1"),
        _ => false,
    });
    assert!(restored, "retry on reused handle with pending handoff must restore SESSION_KEY");

    // Turn 4: subsequent turn on the same handle must NOT re-run handoff.
    let followup = within(
        "followup turn after handoff sent",
        world.serve_with(
            &Surface::default(),
            json!({ "role": "user", "content": "echo" }),
            Some(stored_same_prompt),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            Turns { summary: Some(Ok("PRIOR CONVERSATION SUMMARY")), hand_over_calls: Some(hand_over_calls.clone()), ..Turns::default() },
        ),
    )
    .await;
    let followup_text = completed_text(&followup);
    assert!(!followup_text.contains("PRIOR CONVERSATION SUMMARY"), "subsequent turn must not repeat handoff: {followup_text:?}");
    assert_eq!(hand_over_calls.load(Ordering::SeqCst), 2);
}

/// The prompt `text` as a turn of `world`'s thread on the session it has, its route on `gem` at the effort `high`.
fn serve_on_gem<'a>(world: &'a World, text: &str, stored: Option<Stored>) -> impl Future<Output = TurnEnd> + 'a {
    let turns = Arc::new(Turns::default());
    let request = TurnRequest {
        thread: thread(),
        cwd: world.cwd(),
        stored,
        rules: Some("RULES".to_owned()),
        input: json!({ "role": "user", "content": text }),
        conversation: turns.clone(),
        attachments: turns,
        last_context_tokens: None,
        context_window: None,
    };
    let context = TurnContext { model: "gem".to_owned(), effort: Some("high".to_owned()), ..world.context(CancellationToken::new()) };
    mixdog_acp::runs::serve(&world.agents, &world.preset, request, Arc::new(Surface::default()), context)
}

/// The fake's models, `gem` at two efforts beside `solo`.
const TIERED: &str = r#"[{"modelId":"gem-low","name":"Gem (Low)"},{"modelId":"gem-high","name":"Gem (High)"},{"modelId":"solo","name":"Solo"}]"#;

/// One prompt turn of `session`, reported to `surface`.
async fn run_on(world: &World, session: &Arc<mixdog_acp::session::AgentSession>, surface: &Surface, text: &str) -> TurnEnd {
    let ask = Ask::Prompt(vec![json!({ "type": "text", "text": text })]);
    within("the turn", mixdog_acp::turn::run(session, Arc::new(surface.clone()), ask, world.context(CancellationToken::new()))).await
}

/// A shared server whose start never gets its `initialize` answered is stopped by the app's stop: the stop does not wait on
/// the answer, the server is closed as the end of its input closes it, and the open that waited for it ends at once.
#[tokio::test]
async fn the_apps_stop_ends_a_servers_start_whose_initialize_is_never_answered() {
    let world = World::official(&[("FAKE_AGENT_SILENT_INIT", "1")]);
    let thread = thread();
    let opening = world.agents.session(&thread, &world.preset, world.cwd(), None, None);
    let stop = async {
        world.logs("initialize").await;
        world.agents.shutdown().await;
    };
    let (opened, ()) = within("the open and the stop", async { tokio::join!(opening, stop) }).await;
    assert!(matches!(opened, Err(Refusal::Closed)));
    assert!(world.processes.list().iter().all(|process| process.exit == Some(CLOSED)), "{:?}", world.log());
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));
}

/// A close the agent never answers is cancelled on shutdown (and skipped on a retiring shared server) without a fixed
/// timer: the question returns its answer and its process ends, and a retiring shared server closes via stdin EOF.
#[tokio::test]
async fn a_close_the_agent_never_answers_does_not_hold_up_the_question() {
    let world = World::new(&[("FAKE_AGENT_SILENT_CLOSE", "1")]);
    world.checked().await;
    let before = world.logged("session/close");
    let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| 0_i64);
    let asking = mixdog_acp::runs::ask_once(&world.agents, &world.preset, "default", "SUMMARIZE", "whoami", now);
    let stop = async {
        while world.logged("session/close") <= before {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        world.agents.shutdown().await;
    };
    let (answered, ()) = within("the answer and shutdown", async { tokio::join!(asking, stop) }).await;
    assert!(matches!(&answered, Ok(answered) if answered.text.starts_with("session=sess-1")), "{answered:?}");
    assert!(world.logged("session/close") > before, "the question's session was asked to close: {:?}", world.log());

    // On a shared server that advertises close, a non-retiring detach sends session/close without a timer, while a
    // retiring detach skips session/close and cancels any in-flight close as stdin closes.
    let shared = World::build(&[("FAKE_AGENT_SILENT_CLOSE", "1")], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    shared.checked().await;
    let before = shared.logged("session/close");
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    assert!(shared.answer_in(&a, &shared.cwd(), "whoami").await.starts_with("session=sess-1"));
    assert!(shared.answer_in(&b, &shared.folder("b"), "whoami").await.starts_with("session=sess-2"));
    let server = shared.agents.running(&a).expect("a's agent").connection.clone();
    shared.agents.release(&a);
    within("non-retiring session/close", async {
        while shared.logged("session/close") <= before {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let after_a = shared.logged("session/close");
    shared.agents.release(&b);
    within("the retiring shared server's exit", server.exited().cancelled()).await;
    assert_eq!(shared.logged("session/close"), after_a, "retiring shared server skips session/close: {:?}", shared.log());
}

/// An error the agent answers to no request (`"id": null`, as it answers a line it could not parse) ends nothing: the
/// turn goes on in the same process.
#[tokio::test]
async fn an_error_the_agent_answers_to_no_request_leaves_its_process_running() {
    let world = World::new(&[]);
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "nullerror", None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "fine");
    let session = world.agents.running(&thread()).expect("the session's agent");
    let next = run_on(&world, &session, &Surface::default(), "whoami").await;
    assert!(matches!(next, TurnEnd::Completed { .. }), "{next:?}");
    assert!(!session.connection.exited().is_cancelled());
}

/// A cancel told while no prompt was open (a stop that came as the agent answered the prompt) is written ahead of the next
/// prompt: the agent never reads it as the cancel of that one.
#[tokio::test]
async fn a_cancel_told_before_the_next_prompt_reaches_the_agent_ahead_of_it() {
    let world = World::new(&[]);
    within("the first turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    let session = world.agents.running(&thread()).expect("the session's agent");
    session.cancel(None);
    let end = run_on(&world, &session, &Surface::default(), "whoami").await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    let log = world.log();
    let cancel = log.iter().position(|line| line == "session/cancel").expect("the cancel");
    let prompt = log.iter().rposition(|line| line == "session/prompt").expect("the prompt");
    assert!(cancel < prompt, "{log:?}");
}

/// Cancelling a turn that is waiting on a cancelled prompt the agent never closed ends the wedged process so the next
/// turn opens cleanly without a fixed timer.
#[tokio::test]
async fn a_cancelled_prompt_the_agent_never_closes_does_not_hold_the_next_turn() {
    let world = World::new(&[("FAKE_AGENT_DEAF", "1")]);
    let (thread, surface, cancel) = (thread(), Surface::default(), CancellationToken::new());
    let muted = world.prompt(&thread, &surface, "mute", None, cancel.clone());
    let stop = async {
        world.logs("session/prompt").await;
        cancel.cancel();
    };
    let (end, ()) = within("the stop", async { tokio::join!(muted, stop) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    let held = world.agents.running(&thread).expect("the session's agent");
    assert!(held.holds_cancelled_prompt());

    let (cancel_next, next_surface) = (CancellationToken::new(), Surface::default());
    let waiting = world.serve(&next_surface, json!({ "role": "user", "content": "whoami" }), Some("sess-1"), "default", cancel_next.clone());
    let stop_next = async { cancel_next.cancel() };
    let (end, ()) = within("cancelling the waiting turn", async { tokio::join!(waiting, stop_next) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    within("the end of the agent that held the prompt", held.connection.exited().cancelled()).await;

    let end = within(
        "the recovered turn",
        world.serve(&Surface::default(), json!({ "role": "user", "content": "whoami" }), Some("sess-1"), "default", CancellationToken::new()),
    )
    .await;
    assert!(completed_text(&end).starts_with("session=sess-1 resumed=true"), "{end:?}");
}

/// On a shared server with `Reopen::Resume`, a wedged/unclosed session is never resumed concurrently with its unclosed
/// prompt or farewell `session/cancel`: an otherwise empty server retires so the next turn starts a fresh server, and
/// a server still serving another session starts a fresh session instead of resuming the wedged id.
#[tokio::test]
async fn a_wedged_prompt_on_a_shared_server_is_never_resumed_while_its_cancel_or_prompt_is_open() {
    // Alone on the shared server: cancelling the waiting turn retires the wedged server instead of keeping it leased.
    let solo = World::official(&[("FAKE_AGENT_DEAF", "1")]);
    let (cancel1, surface1) = (CancellationToken::new(), Surface::default());
    let muted = solo.serve(&surface1, json!({ "role": "user", "content": "mute" }), None, "default", cancel1.clone());
    let stop1 = async {
        solo.logs("session/prompt").await;
        cancel1.cancel();
    };
    let (end, ()) = within("first stop", async { tokio::join!(muted, stop1) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    let wedged = solo.agents.running(&thread()).expect("the session's agent");
    assert!(wedged.holds_cancelled_prompt());
    let server1 = wedged.connection.clone();

    let (cancel2, surface2) = (CancellationToken::new(), Surface::default());
    let waiting = solo.serve(&surface2, json!({ "role": "user", "content": "whoami" }), Some("sess-1"), "default", cancel2.clone());
    let stop2 = async { cancel2.cancel() };
    let (end, ()) = within("second stop", async { tokio::join!(waiting, stop2) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    within("retiring the wedged shared server", server1.exited().cancelled()).await;
    assert!(solo.agents.running(&thread()).is_none());

    let end = within(
        "recovered turn on fresh server",
        solo.serve(&Surface::default(), json!({ "role": "user", "content": "whoami" }), Some("sess-1"), "default", CancellationToken::new()),
    )
    .await;
    assert!(completed_text(&end).starts_with("session=sess-1 resumed=true"), "{end:?}");
    let fresh = solo.agents.running(&thread()).expect("the recovered session");
    assert_ne!(fresh.connection.handle(), server1.handle());
    assert_eq!(solo.logged("start acp"), 2, "{:?}", solo.log());

    // Alongside another active session on a close-capable shared server: the server keeps serving the keeper, while the wedged id is never resumed on it.
    let shared = World::build(&[("FAKE_AGENT_DEAF", "1")], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    let keeper = ThreadId::from("sess_keeper");
    assert!(shared.answer_in(&keeper, &shared.folder("keeper"), "whoami").await.starts_with("session=sess-1"));
    let server = shared.agents.running(&keeper).expect("keeper's agent").connection.clone();

    let (cancel1, surface1) = (CancellationToken::new(), Surface::default());
    let muted = shared.serve(&surface1, json!({ "role": "user", "content": "mute" }), None, "default", cancel1.clone());
    let stop1 = async {
        while shared.logged("session/prompt") < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        cancel1.cancel();
    };
    let (end, ()) = within("shared first stop", async { tokio::join!(muted, stop1) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(shared.agents.running(&thread()).expect("wedged session").holds_cancelled_prompt());

    let (cancel2, surface2) = (CancellationToken::new(), Surface::default());
    let waiting = shared.serve(&surface2, json!({ "role": "user", "content": "whoami" }), Some("sess-2"), "default", cancel2.clone());
    let stop2 = async { cancel2.cancel() };
    let (end, ()) = within("shared second stop", async { tokio::join!(waiting, stop2) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(!server.exited().is_cancelled(), "the shared server stays up for the keeper");

    let end = within(
        "fresh session on shared server",
        shared.serve(&Surface::default(), json!({ "role": "user", "content": "whoami" }), Some("sess-2"), "default", CancellationToken::new()),
    )
    .await;
    assert!(completed_text(&end).starts_with("session=sess-3 resumed=false"), "{end:?}");
    assert_eq!(shared.logged("session/resume sess-2"), 0, "wedged sessionId must never be resumed on the same server: {:?}", shared.log());
    assert_eq!(shared.agents.running(&thread()).expect("fresh session").connection.handle(), server.handle());
    assert!(shared.answer_in(&keeper, &shared.folder("keeper"), "whoami").await.starts_with("session=sess-1"));

    // Direct detach of a wedged session inside Agents::session (cwd change) also starts a fresh session cleanly.
    let (cancel3, surface3) = (CancellationToken::new(), Surface::default());
    let muted = shared.serve(&surface3, json!({ "role": "user", "content": "mute" }), Some("sess-3"), "default", cancel3.clone());
    let stop3 = async {
        while shared.logged("session/prompt") < 5 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        cancel3.cancel();
    };
    let (end, ()) = within("shared third stop", async { tokio::join!(muted, stop3) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    let moved = shared.folder("moved");
    let reopened = within("reopening after cwd change", shared.agents.session(&thread(), &shared.preset, moved, Some(held("sess-3")), Some("RULES".into())))
        .await
        .expect("fresh session opened");
    assert_eq!(reopened.session_id, "sess-4");
    assert!(reopened.restarted);
    assert_eq!(shared.logged("session/resume sess-3"), 0, "{:?}", shared.log());
}

/// What the shared server sends of a session before the answer that opens it names it (a first report) reaches the session.
#[tokio::test]
async fn what_the_shared_server_sends_of_a_session_before_its_open_is_answered_reaches_it() {
    let world = World::official_shared(&[("FAKE_AGENT_EARLY_UPDATE", "1")]);
    let session = within("the open", world.agents.session(&thread(), &world.preset, world.cwd(), None, None)).await.expect("the session");
    assert_eq!(session.context_use(), Some(mixdog_acp::session::ContextUse { used: 7, size: 700 }));
}

/// What a load that failed replayed of the stored session is none of the session opened in its place.
#[tokio::test]
async fn what_a_failed_load_replayed_is_none_of_the_session_opened_in_its_place() {
    let world = World::build(&[("FAKE_AGENT_LOAD_FAILS", "1")], |preset, _| preset.quirks.reopen = mixdog_acp::preset::Reopen::Load);
    within("the first turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    world.agents.release(&thread());
    let surface = Surface::default();
    let end = within("the reopened turn", world.prompt(&thread(), &surface, "whoami", Some("sess-1"), CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1 resumed=false loaded=false"), "{end:?}");
    assert_eq!(world.logged("session/load"), 1);
    let replayed = |text: &str| text.contains("replayed");
    let rows = surface.rows();
    assert!(!replayed(&surface.streamed()) && !rows.iter().any(|row| row["content"].as_str().is_some_and(replayed)), "{rows:?}");
}

/// An agent that states the close it does not offer as `null` is never asked to close a session across `check_cli`,
/// `probe`, one-off questions, and shared-server session detach.
#[tokio::test]
async fn an_agent_that_states_its_close_as_null_is_never_asked_to_close() {
    let cli = World::new(&[("FAKE_AGENT_CLOSE_NULL", "1")]);
    cli.checked().await;
    assert_eq!(cli.logged("session/new"), 1, "check_cli probed a session: {:?}", cli.log());
    assert_eq!(cli.logged("session/close"), 0, "check_cli must not send session/close when close is null: {:?}", cli.log());
    let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| 0_i64);
    within("the answer", mixdog_acp::runs::ask_once(&cli.agents, &cli.preset, "default", "SUMMARIZE", "whoami", now)).await.expect("an answer");
    assert_eq!(cli.logged("session/close"), 0, "session.close must not send session/close when close is null: {:?}", cli.log());

    let official = World::official_shared(&[("FAKE_AGENT_CLOSE_NULL", "1")]);
    #[allow(clippy::disallowed_methods, reason = "force a fresh probe instead of reading the cached probe file")]
    let _ = std::fs::remove_file(official.dir.path().join("acp-agents").join("probe-cache.json"));
    official.checked().await;
    assert_eq!(official.logged("session/new"), 1, "probe opened a session: {:?}", official.log());
    assert_eq!(official.logged("session/close"), 0, "probe must not send session/close when close is null: {:?}", official.log());
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    assert!(official.answer_in(&a, &official.cwd(), "whoami").await.starts_with("session=sess-1"));
    assert!(official.answer_in(&b, &official.folder("b"), "whoami").await.starts_with("session=sess-2"));
    official.agents.release(&a);
    official.agents.release(&b);
    assert_eq!(official.logged("session/close"), 0, "shared detach must not send session/close when close is null: {:?}", official.log());
}

/// A reopen the agent refuses for a sign-in that no longer holds signs the agent out: no new session is opened in place
/// of the stored one.
#[tokio::test]
async fn a_reopen_refused_for_the_sign_in_signs_the_agent_out_and_opens_no_new_session() {
    let world = World::new(&[("FAKE_AGENT_RESUME_AUTH", "1")]);
    within("the first turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    world.agents.release(&thread());
    let opened = within("the reopen", world.agents.session(&thread(), &world.preset, world.cwd(), Some(held("sess-1")), Some("RULES".into()))).await;
    let refused = opened.err();
    assert!(refused.as_ref().is_some_and(Refusal::signed_out), "{refused:?}");
    assert_eq!(world.agents.status()["agents"][0]["state"], "signedOut");
}

/// What the agent writes last before it exits, with no end of line after it, arrives: the prompt's answer on stdout, and
/// the line on stderr.
#[tokio::test]
async fn what_the_agent_writes_last_with_no_end_of_line_still_arrives() {
    let world = World::new(&[]);
    let session = within("the open", world.agents.session(&thread(), &world.preset, world.cwd(), None, None)).await.expect("the agent starts");
    let mut lines = session.connection.stderr_lines();
    let end = run_on(&world, &session, &Surface::default(), "lastword").await;
    assert!(matches!(&end, TurnEnd::Failed { message, code: Some(-32603), reported: true, .. } if message == "out of words"), "{end:?}");
    let mut told = Vec::new();
    while let Some(line) = within("the end of stderr", lines.recv()).await {
        told.push(line);
    }
    assert!(told.iter().any(|line| line == "the last stderr words"), "{told:?}");
}

/// A stderr line is told up to its bound, however long the agent makes it.
#[tokio::test]
async fn a_stderr_line_is_told_up_to_its_bound() {
    let world = World::new(&[]);
    let session = within("the open", world.agents.session(&thread(), &world.preset, world.cwd(), None, None)).await.expect("the agent starts");
    let mut lines = session.connection.stderr_lines();
    run_on(&world, &session, &Surface::default(), "noisy").await;
    let line = within("the line", lines.recv()).await.expect("the line");
    assert_eq!(line.len(), 32 * 1024);
}

/// A session whose shared server was retired while it opened is not kept as the thread's.
#[tokio::test]
async fn a_session_whose_server_was_retired_while_it_opened_is_not_kept() {
    let world = World::official(&[("FAKE_AGENT_NEW_UNTIL", "answer-the-open")]);
    let thread = thread();
    let opening = world.agents.session(&thread, &world.preset, world.cwd(), None, None);
    let retire = async {
        world.logs("session/new").await;
        world.agents.release_all();
        #[allow(clippy::disallowed_methods, reason = "the agent answers the open")]
        std::fs::write(world.dir.path().join("answer-the-open"), "").expect("the answer");
    };
    let (opened, ()) = within("the open", async { tokio::join!(opening, retire) }).await;
    assert!(world.agents.running(&thread).is_none(), "a session gone while it opened is not kept");
    assert!(opened.is_err());
}

/// A model option of the agent's whose choices are grouped lists the choices of every group.
#[test]
fn a_grouped_model_option_lists_the_models_of_every_group() {
    let answer = json!({ "configOptions": [{ "id": "model", "category": "model", "type": "select", "currentValue": "b", "options": [
        { "group": "fast", "name": "Fast", "options": [{ "value": "a", "name": "A" }] },
        { "group": "deep", "name": "Deep", "options": [{ "value": "b", "name": "B" }, { "value": "c" }] },
    ] }] });
    let models = mixdog_acp::session::Models::of(&answer);
    assert_eq!(models.available.iter().map(|model| model.id.as_str()).collect::<Vec<_>>(), ["a", "b", "c"]);
    assert_eq!((models.current.as_deref(), models.config_option.as_deref()), (Some("b"), Some("model")));
}

/// The model the agent tells it put itself on (its model option at its `thought_level`) is the session's: a route's model
/// is set again where it is not that one.
#[tokio::test]
async fn a_model_the_agent_tells_it_is_on_is_the_sessions_and_the_routes_is_set_again() {
    let world = World::new(&[("FAKE_AGENT_MODELS", TIERED)]);
    within("the switch", serve_on_gem(&world, "switch gem low", None)).await;
    let session = world.agents.running(&thread()).expect("the session's agent");
    assert_eq!(session.models().current.as_deref(), Some("gem-low"));
    let end = within("the next turn", serve_on_gem(&world, "whoami", Some(held("sess-1")))).await;
    assert!(completed_text(&end).contains(" model=gem-high "), "{end:?}");
}

/// A reopened session whose answer lists no models runs the route's model at its effort, as the agent listed it.
#[tokio::test]
async fn a_reopened_session_whose_answer_lists_no_models_runs_the_routes_effort() {
    let world = World::new(&[("FAKE_AGENT_MODELS", TIERED)]);
    let end = within("the first turn", serve_on_gem(&world, "whoami", None)).await;
    assert!(completed_text(&end).contains(" model=gem-high "), "{end:?}");
    world.agents.release(&thread());
    let end = within("the reopened turn", serve_on_gem(&world, "whoami", Some(held("sess-1")))).await;
    assert!(completed_text(&end).starts_with("session=sess-1 resumed=true") && completed_text(&end).contains(" model=gem-high "), "{end:?}");
}

/// A call an earlier turn left running that ends while a cancelled prompt is still open is shown by the next turn.
#[tokio::test]
async fn a_background_call_that_ends_while_a_cancelled_prompt_is_open_is_shown_by_the_next_turn() {
    let world = World::new(&[]);
    let first = Surface::default();
    within("the first turn", world.prompt(&thread(), &first, "keep", None, CancellationToken::new())).await;
    let made = first.rows()[0]["toolCalls"][0]["id"].clone();
    let (thread, surface, cancel) = (thread(), Surface::default(), CancellationToken::new());
    let muted = world.prompt(&thread, &surface, "mute", None, cancel.clone());
    let stop = async {
        while world.logged("session/prompt") < 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        cancel.cancel();
    };
    let (end, ()) = within("the stop", async { tokio::join!(muted, stop) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    let next = Surface::default();
    let end = within("the next turn", world.prompt(&thread, &next, "whoami", None, CancellationToken::new())).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    let rows = next.rows();
    assert!(rows.iter().any(|row| row["toolCalls"][0]["arguments"]["resultOf"] == made), "{rows:?}");
}

/// A report of its context the agent makes after its prompt was answered is told by the next turn, and its window is kept.
#[tokio::test]
async fn a_report_the_agent_makes_after_its_prompt_is_answered_is_told_by_the_next_turn() {
    let world = World::new(&[]);
    let input = |text: &str| json!({ "role": "user", "content": text });
    within("the turn", world.serve(&Surface::default(), input("latereport"), None, "default", CancellationToken::new())).await;
    let session = world.agents.running(&thread()).expect("the session's agent");
    within("the late report", async {
        while session.context_use().is_none() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let next = Surface::default();
    within("the next turn", world.serve(&next, input("whoami"), Some("sess-1"), "default", CancellationToken::new())).await;
    let windows: Vec<Value> = next
        .events()
        .into_iter()
        .filter_map(|event| match event {
            Event::Header(change) => change.set.get("rawContextWindow").cloned(),
            _ => None,
        })
        .collect();
    assert_eq!(windows, [json!(2000)], "{:?}", next.events());
    assert_eq!(world.agents.reported_window(&world.preset, "default"), Some(2000));
}

/// A read the agent of a session's own process makes in the name of another session is refused.
#[tokio::test]
async fn a_read_that_names_another_session_than_the_processs_own_is_refused() {
    let world = World::new(&[]);
    let note = world.dir.path().join("note.txt");
    let end =
        within("the turn", world.prompt(&thread(), &Surface::default(), &format!("readas sess-9 {}", note.display()), None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "error:the read names no session this client holds open");
}

/// Item 1: A `resource_link` attachment pointing into a BlobStore outside `cwd` is readable by `fs/read_text_file`
/// only for the session it was attached to, while siblings, unrelated sessions in the same `cwd`, and reopened sessions
/// after release are denied.
#[tokio::test]
async fn attached_resource_link_outside_cwd_is_readable_by_agent() {
    let world = World::new(&[]);
    let outside = tempfile::tempdir().expect("outside blobs");
    let attached = outside.path().join("attached.txt");
    let sibling = outside.path().join("secret.txt");
    #[allow(clippy::disallowed_methods, reason = "test seeds outside attachment files")]
    std::fs::write(&attached, "hello from blob\n").expect("write attached");
    #[allow(clippy::disallowed_methods, reason = "test seeds outside sibling file")]
    std::fs::write(&sibling, "not allowed\n").expect("write sibling");

    let mut turns = Turns::default();
    turns.extra_paths.insert("ext".into(), attached.to_string_lossy().into_owned());
    let input = json!({
        "role": "user",
        "content": [
            { "type": "file", "name": "attached.txt", "attachmentRef": "ext", "mimeType": "text/plain" },
            { "type": "text", "text": format!("read {}", attached.display()) }
        ]
    });
    let end = within("attached read", world.serve_with(&Surface::default(), input, None, Some("RULES"), "default", CancellationToken::new(), turns)).await;
    assert_eq!(completed_text(&end), "read:hello from blob\n");
    let session_id = world.agents.running(&thread()).expect("running session").session_id.clone();

    let denied = within(
        "sibling denied",
        world.serve_with(
            &Surface::default(),
            json!({ "role": "user", "content": format!("read {}", sibling.display()) }),
            Some(held(&session_id)),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            Turns::default(),
        ),
    )
    .await;
    assert!(completed_text(&denied).starts_with("error:"), "sibling outside cwd must be denied: {denied:?}");

    // An unrelated session in the same `cwd` must NOT inherit the first session's attached file allowlist.
    let other_thread = ThreadId::from("t2".to_owned());
    let other =
        within("other session read", world.prompt(&other_thread, &Surface::default(), &format!("read {}", attached.display()), None, CancellationToken::new()))
            .await;
    assert!(completed_text(&other).starts_with("error:"), "other session in same cwd must be denied: {other:?}");

    // Ending the session evicts its allowlist: a fresh session on the same thread cannot read it without re-attaching.
    world.agents.release(&thread());
    let after_end = world.ask(&Surface::default(), &format!("read {}", attached.display()), Turns::default()).await;
    assert!(completed_text(&after_end).starts_with("error:"), "released session allowlist must be evicted: {after_end:?}");
}

/// Item 2: Non-text content in message chunks and tool results reaches the transcript, images are stored once and
/// rendered as `media` cards with no raw base64 retained, and both official Antigravity and `agy` CLI `generate_image`
/// shapes produce a media image card.
#[tokio::test]
async fn nontext_chunks_and_both_generate_image_shapes_store_and_render_media_cards() {
    let world = World::official(&[]);
    let surface = Surface::default();
    let turns = Turns::default();
    let kept = turns.kept_images.clone();
    let end = world.ask(&surface, "nontext", turns).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");

    let streamed = surface.streamed();
    assert!(streamed.contains("[audio (audio/wav)]"), "{streamed}");
    assert!(streamed.contains("inline resource"), "{streamed}");
    assert!(streamed.contains("link.md"), "{streamed}");

    let rows = surface.rows();
    let serialized = Value::Array(rows.clone()).to_string();
    assert!(!serialized.contains("iVBORw=="), "chunk base64 must not be retained in rows: {serialized}");
    assert!(!serialized.contains("aW1n"), "tool image base64 must not be retained in rows: {serialized}");
    assert_eq!(kept.lock().unwrap().len(), 2, "chunk image and generate_image each stored once");

    let media_calls: Vec<&Value> = rows.iter().filter_map(|row| row["toolCalls"].as_array()).flatten().filter(|call| call["name"] == "media").collect();
    assert_eq!(media_calls.len(), 2, "one card for chunk image, one single card for generate_image: {rows:?}");
    let results: Vec<Value> =
        rows.iter().filter(|row| row["role"] == "tool").filter_map(|row| row["content"].as_str().and_then(|s| serde_json::from_str::<Value>(s).ok())).collect();
    assert!(results.iter().any(|r| r["assetId"] == "asset-1" && r["kind"] == "image"), "{results:?}");
    assert!(results.iter().any(|r| r["assetId"] == "asset-2" && r["prompt"] == "a red fox"), "{results:?}");

    // agy CLI shape: "Generated image is saved at <path>." pointing under the agent's home folder.
    let cli_world = World::new(&[]);
    let img_dir = cli_world.dir.path().join("home").join("out");
    let img_path = img_dir.join("cat.png");
    #[allow(clippy::disallowed_methods, reason = "test seeds saved image under agent home")]
    std::fs::create_dir_all(&img_dir).and_then(|()| std::fs::write(&img_path, b"\x89PNG\r\n\x1a\ncat")).expect("seed image");
    let cli_surface = Surface::default();
    let cli_turns = Turns::default();
    let cli_kept = cli_turns.kept_images.clone();
    let cli_end = cli_world.ask(&cli_surface, &format!("agyimage {}", img_path.display()), cli_turns).await;
    assert!(matches!(cli_end, TurnEnd::Completed { .. }), "{cli_end:?}");
    assert_eq!(cli_kept.lock().unwrap().len(), 1);
    assert_eq!(cli_kept.lock().unwrap()[0].bytes, b"\x89PNG\r\n\x1a\ncat");
    let cli_rows = cli_surface.rows();
    assert!(
        cli_rows.iter().any(|row| row["role"] == "tool" && row["content"].as_str().is_some_and(|s| s.contains("\"assetId\":\"asset-1\""))),
        "agy CLI saved image renders as media card: {cli_rows:?}"
    );
}

/// Items 3 & 10: `usage_update.cost` and `cachedWriteTokens` are preserved, a subsequent turn with no `usage_update`
/// does not re-report the previous turn's context, and agent-side cancel preserves its usage.
#[tokio::test]
async fn usage_cost_cached_write_no_stale_context_and_agent_cancel_usage() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end1 = world.ask(&surface, "costusage", Turns::default()).await;
    assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");
    let usages1: Vec<TurnUsage> = surface
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Usage(u) => Some(u),
            _ => None,
        })
        .collect();
    assert_eq!(usages1.len(), 1);
    assert_eq!(usages1[0].cached_write_tokens, 300);
    assert_eq!(usages1[0].cost, mixdog_core_api::domain::provider::UsdTicks::from_usd(0.042));
    assert_eq!(usages1[0].context.map(|c| (c.used, c.size)), Some((500, 10000)));
    assert!(mixdog_acp::surface::input_excludes_cache(&usages1[0]));

    // Second turn on the same session sends no usage_update -> context must be None (not stale 500/10000).
    let surface2 = Surface::default();
    let end2 = within("plain turn", world.prompt(&thread(), &surface2, "plainusage", None, CancellationToken::new())).await;
    assert!(matches!(end2, TurnEnd::Completed { .. }), "{end2:?}");
    let usages2: Vec<TurnUsage> = surface2
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Usage(u) => Some(u),
            _ => None,
        })
        .collect();
    assert_eq!(usages2.len(), 1);
    assert_eq!(usages2[0].context, None, "must not re-report previous turn's context");

    // Third turn cancelled by agent carries usage -> preserved on Interrupted turn.
    let surface3 = Surface::default();
    let end3 = within("agent cancel", world.prompt(&thread(), &surface3, "agentcancel", None, CancellationToken::new())).await;
    assert_eq!(end3, TurnEnd::Interrupted);
    let usages3: Vec<TurnUsage> = surface3
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Usage(u) => Some(u),
            _ => None,
        })
        .collect();
    assert_eq!(usages3.len(), 1);
    assert_eq!((usages3[0].input_tokens, usages3[0].output_tokens), (33, 7));
}

/// Item 4: Concurrent Mixdog MCP calls do not stall the turn loop or sibling MCP calls while another holds its lane.
#[tokio::test]
async fn concurrent_mixdog_mcp_calls_run_without_stalling_turn_loop_or_siblings() {
    let (world, tools) = handing(&[]);
    let surface = Surface::default();
    let calling = tools.prompt(&world, &surface, "concurrent slow read");
    let drive = async {
        // Wait until the sibling `read` completed and streamed its text WHILE `slow` is still blocked!
        surface.until(|events| events.iter().any(|e| matches!(e, Event::Delta(t) if t.contains("second=read ran")))).await;
        tools.release.add_permits(1);
    };
    let (end, ()) = within("concurrent mcp calls", async { tokio::join!(calling, drive) }).await;
    let text = completed_text(&end);
    assert!(text.contains("second=read ran") && text.contains("first=slow ended"), "{text}");
}

/// Item 5: Cancelling during `session/request_permission` drops the pending approval future, answers `cancelled`, and
/// prevents queued permission requests from running after cancel.
#[tokio::test]
async fn cancelling_during_permission_drops_ask_answers_cancelled_and_skips_queued() {
    let world = World::new(&[]);
    let surface = Surface::default();
    surface.0.holds_asks.store(true, Ordering::SeqCst);
    let cancel = CancellationToken::new();
    let t = thread();
    let asking = world.prompt(&t, &surface, "twoasks", None, cancel.clone());
    let stop = async {
        surface.until(|_| !surface.0.asks.lock().unwrap().is_empty()).await;
        cancel.cancel();
    };
    let (end, ()) = within("cancelled permission", async { tokio::join!(asking, stop) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    assert_eq!(surface.0.asks.lock().unwrap().len(), 1, "queued second permission must never open an approval card");
    assert_eq!(surface.0.dropped_asks.load(Ordering::SeqCst), 1, "pending approval future must be dropped on cancel");
    world.logs("permission answered sess-1 cancelled").await;
}

/// Items 7 & 11: All parts dropped by `promptCapabilities` does not send empty `prompt: []`, does not trigger
/// `hand_over()` or leave an orphaned session; `mediaType` is honored for image detection; inline `attachment:///{name}`
/// URIs are percent-encoded.
#[tokio::test]
async fn prompt_parts_mediatype_and_percent_encoded_inline_attachment_uri() {
    // All parts dropped (no image capability, image-only prompt) -> fails cleanly without prompting agent, running
    // handover, or leaving a fresh session orphaned.
    let no_img = World::new(&[("FAKE_AGENT_NO_IMAGES", "1")]);
    let no_img_surface = Surface::default();
    let img_only = json!({ "role": "user", "content": [{ "type": "file", "mediaType": "image/png", "data": "aW1n" }] });
    let turns = Turns { summary: Some(Ok("prior summary")), ..Turns::default() };
    let end = within("dropped prompt", no_img.serve_with(&no_img_surface, img_only, None, Some("RULES"), "default", CancellationToken::new(), turns)).await;
    assert!(matches!(end, TurnEnd::Failed { reported: false, .. }), "{end:?}");
    assert_eq!(no_img.logged("session/prompt"), 0, "must not send empty prompt: []");
    assert!(no_img.agents.running(&thread()).is_none(), "must not leave an orphaned session after an all-dropped prompt");
    let handover_notice = no_img_surface.events().into_iter().any(|e| matches!(e, Event::Notice(text) if text.contains("summarized")));
    assert!(!handover_notice, "must not run handover when all prompt parts are dropped: {:?}", no_img_surface.events());

    // mediaType: "image/png" detected as image when agent supports images.
    let with_img = World::new(&[]);
    let media_type_input = json!({
        "role": "user",
        "content": [
            { "type": "file", "mediaType": "image/png", "data": "aW1n" },
            { "type": "text", "text": "whoami" }
        ]
    });
    let end = within("mediatype image", with_img.serve(&Surface::default(), media_type_input, None, "default", CancellationToken::new())).await;
    assert!(completed_text(&end).contains("images=1"), "{end:?}");

    // Percent-encoded inline attachment:///{name} URI.
    let embedded = World::new(&[("FAKE_AGENT_EMBEDDED", "1")]);
    let inline = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, "spec body");
    let inline_input = json!({
        "role": "user",
        "content": [
            { "type": "file", "name": "my spec #1?.md", "mimeType": "text/markdown", "data": inline },
            { "type": "text", "text": "files" }
        ]
    });
    let end = within("inline uri", embedded.serve(&Surface::default(), inline_input, None, "default", CancellationToken::new())).await;
    assert!(completed_text(&end).contains("attachment:///my%20spec%20%231%3F.md"), "{end:?}");
}

/// Item 8: `refusal`, `max_tokens`, and `max_turn_requests` surface why the turn stopped and do not leave open tool
/// calls labelled as still running on user turns or `ask_once`.
#[tokio::test]
async fn cut_short_stop_reasons_surface_why_and_close_open_calls() {
    let world = World::new(&[]);
    for (reason, expected_why) in [("refusal", "refused"), ("max_tokens", "output tokens"), ("max_turn_requests", "model requests")] {
        let surface = Surface::default();
        let end = world.ask(&surface, &format!("stopreason {reason}"), Turns::default()).await;
        assert!(matches!(&end, TurnEnd::Completed { stop_reason: Some(r), .. } if r == reason), "{end:?}");
        assert!(surface.notices().iter().any(|n| n.contains(expected_why)), "{reason}: {:?}", surface.notices());
        let rows = surface.rows();
        let tool_row = rows.iter().find(|r| r["role"] == "tool").expect("closed tool row");
        let content = tool_row["content"].as_str().unwrap_or_default();
        assert!(!content.contains("Still running"), "{reason}: {content}");
        assert!(content.contains(expected_why), "{reason}: {content}");

        let asked = within(
            "ask_once cut short",
            mixdog_acp::runs::ask_once(&world.agents, &world.preset, "default", "RULES", &format!("stopreason {reason}"), Arc::new(|| 0_i64)),
        )
        .await;
        let err = asked.expect_err("ask_once must fail on cut-short stop reason");
        assert!(err.contains(expected_why), "{reason}: {err}");
    }
}

/// Item 9: `Judged::Refused` and `ApprovalResolution::Unavailable` fall back to `reject_always` when `reject_once` is
/// absent.
#[tokio::test]
async fn refused_and_unavailable_approvals_fall_back_to_reject_always() {
    let (world, tools) = handing(&[]);
    // ApprovalResolution::Unavailable (Surface has no queued answers -> Unavailable).
    let end_unavail = tools.prompt(&world, &Surface::default(), "rejectonly").await;
    assert_eq!(completed_text(&end_unavail), "option:deny_always");

    // Judged::Refused (Witness denies file paths containing "secret").
    let end_refused = tools.prompt(&world, &Surface::default(), "rejectonly /w/secret.txt").await;
    assert_eq!(completed_text(&end_refused), "option:deny_always");
}

/// Item 12: A `tool_call_update` arriving after call close reaches the transcript.
#[tokio::test]
async fn late_tool_call_update_after_close_reaches_transcript() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = world.ask(&surface, "lateupdate", Turns::default()).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    let rows = surface.rows();
    assert!(rows.iter().any(|r| r["role"] == "tool" && r["content"] == "initial"), "{rows:?}");
    assert!(rows.iter().any(|r| r["role"] == "tool" && r["content"] == "updated final"), "{rows:?}");
}

/// Item 13: Inbound `RpcError.data` classifies failure codes in `turn.rs`, and `ask_once` passes the route's effort.
#[tokio::test]
async fn rpc_error_data_classifies_failure_and_ask_once_passes_effort() {
    let world = World::new(&[]);
    let end = world.ask(&Surface::default(), "errdata", Turns::default()).await;
    assert!(matches!(&end, TurnEnd::Failed { code: Some(-32002), message, reported: true, .. } if message.contains("Session not found")), "{end:?}");

    let tiered =
        World::build(&[("FAKE_AGENT_MODELS", r#"[{"modelId":"gem-low","name":"Gem (Low)"},{"modelId":"gem-high","name":"Gem (High)"}]"#)], |preset, _| {
            preset.quirks.effort_tiers = vec!["low".into(), "high".into()];
        });
    let answered =
        within("ask_once effort", mixdog_acp::runs::ask_once(&tiered.agents, &tiered.preset, ("gem", Some("low")), "RULES", "whoami", Arc::new(|| 0_i64)))
            .await
            .expect("ask_once succeeds");
    assert!(answered.text.contains("model=gem-low"), "{answered:?}");
}

/// Regression: `generate_image` recognized only on `tool_call_update` via `rawOutput.{imageName, imagePath}` emits a
/// `media` card once, and `Reply::late_result` for a background `generate_image` emits a single `media` card without
/// duplicating it.
#[tokio::test]
async fn generate_image_recognized_on_update_and_late_result_emit_single_media_card() {
    // Case 1: Opened initially as `antigravity_other`, recognized as `generate_image` only on completion update.
    let world = World::official(&[]);
    let surface = Surface::default();
    let turns = Turns::default();
    let kept = turns.kept_images.clone();
    let end = world.ask(&surface, "lateimage", turns).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    assert_eq!(kept.lock().unwrap().len(), 1, "image stored once");
    let rows = surface.rows();
    let media_calls: Vec<&Value> = rows.iter().filter_map(|row| row["toolCalls"].as_array()).flatten().filter(|call| call["name"] == "media").collect();
    assert_eq!(media_calls.len(), 1, "standalone media card emitted once: {rows:?}");
    assert!(
        rows.iter().any(|row| row["role"] == "tool" && row["content"].as_str().is_some_and(|s| s.contains("\"assetId\":\"asset-1\""))),
        "media card result holds stored assetId: {rows:?}"
    );

    // Case 2: Background `generate_image` completed in a later turn via `Reply::late_result`.
    let bg_world = World::official(&[]);
    let s1 = Surface::default();
    let end1 = bg_world.ask(&s1, "bgimage", Turns::default()).await;
    assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");
    let bg_session = bg_world.agents.running(&thread()).expect("running session").session_id.clone();

    let s2 = Surface::default();
    let t2 = Turns::default();
    let kept2 = t2.kept_images.clone();
    let end2 = within(
        "finishbgimage",
        bg_world.serve_with(
            &s2,
            json!({ "role": "user", "content": "finishbgimage" }),
            Some(held(&bg_session)),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            t2,
        ),
    )
    .await;
    assert!(matches!(end2, TurnEnd::Completed { .. }), "{end2:?}");
    assert_eq!(kept2.lock().unwrap().len(), 1, "background image stored once");
    let rows2 = s2.rows();
    let media_calls2: Vec<&Value> = rows2.iter().filter_map(|row| row["toolCalls"].as_array()).flatten().filter(|call| call["name"] == "media").collect();
    assert_eq!(media_calls2.len(), 1, "late_result must emit exactly one media card without duplicating: {rows2:?}");
    assert!(
        rows2.iter().any(|row| row["role"] == "tool" && row["content"].as_str().is_some_and(|s| s.contains("\"assetId\":\"asset-1\""))),
        "late_result media card holds stored assetId: {rows2:?}"
    );
}

/// `Reply::close` propagates terminal transcript write failures on normal AND cut-short (`max_tokens`,
/// `max_turn_requests`, `refusal`) completions instead of reporting `TurnEnd::Completed` after dropping the final row.
#[tokio::test]
async fn reply_close_terminal_write_error_fails_turn_instead_of_completing() {
    for prompt in ["whoami", "stopreason max_tokens", "stopreason max_turn_requests", "stopreason refusal"] {
        let world = World::new(&[]);
        let surface = Surface::default();
        surface.0.refuses_assistant_text.store(true, Ordering::SeqCst);

        let end = world.ask(&surface, prompt, Turns::default()).await;
        assert!(
            matches!(&end, TurnEnd::Failed { message, reported: false, notice: Some(n), .. } if message.contains("could not be saved") && n.code == "acp-save-failed"),
            "terminal commit failure for `{prompt}` must fail the turn cleanly with acp-save-failed: {end:?}"
        );
    }
}

/// Reusing an in-process ACP session checks the rules digest so changed rules force a fresh `session/new` (never
/// resuming the stale stored session), apply the new rules cleanly, and emit the reopen-summary notice when
/// replacing the earlier ACP session summarizes the conversation (#527).
#[tokio::test]
async fn reused_session_with_changed_rules_digest_reopens_and_applies_new_rules() {
    let world = World::new(&[]);
    let first_surface = Surface::default();
    let end1 = within(
        "first rules turn",
        world.serve_with(
            &first_surface,
            json!({ "role": "user", "content": "whoami" }),
            None,
            Some("RULES-V1"),
            "default",
            CancellationToken::new(),
            Turns::default(),
        ),
    )
    .await;
    assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");
    assert!(first_surface.notices().is_empty(), "first turn emits no replacement notice: {:?}", first_surface.notices());
    let first_session = world.agents.running(&thread()).expect("running session").clone();
    let stored_v1 = Stored { session_id: first_session.session_id.clone(), prompt: first_session.prompt.clone() };

    let second_surface = Surface::default();
    let turns = Turns { summary: Some(Ok("## User\nearlier talk")), ..Turns::default() };
    let end2 = within(
        "changed rules turn",
        world.serve_with(
            &second_surface,
            json!({ "role": "user", "content": "whoami" }),
            Some(stored_v1),
            Some("RULES-V2"),
            "default",
            CancellationToken::new(),
            turns,
        ),
    )
    .await;
    let text2 = completed_text(&end2);
    assert!(text2.contains("resumed=false"), "changed rules must open a fresh session, not resume the stale one: {text2}");
    assert!(text2.contains("append=RULES-V2"), "fresh session must apply the new rules: {text2}");
    assert!(text2.contains("## User\nearlier talk"), "fresh session must receive the handover summary: {text2}");
    assert_eq!(
        second_surface.notices(),
        ["Antigravity could not reopen its earlier session: the conversation above was summarized for the new one."],
        "replacing an earlier ACP session with a handover summary must notify the user"
    );
    assert_eq!(world.logged("session/resume"), 0, "stale session must not be resumed: {:?}", world.log());
    let second_session = world.agents.running(&thread()).expect("fresh session");
    assert_ne!(second_session.prompt, first_session.prompt);
}

#[tokio::test]
async fn cold_reopen_adding_rules_without_prior_digest_opens_fresh_session() {
    let world = World::new(&[]);
    let first_surface = Surface::default();
    let end1 = within(
        "first turn without rules",
        world.serve_with(&first_surface, json!({ "role": "user", "content": "whoami" }), None, None, "default", CancellationToken::new(), Turns::default()),
    )
    .await;
    assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");
    let first_session = world.agents.running(&thread()).expect("running session").clone();
    assert_eq!(first_session.prompt, None);
    let stored_without_digest = Stored { session_id: first_session.session_id.clone(), prompt: None };

    // Simulate a cold restart: no live handle remains, only the stored session ID with no recorded prompt digest.
    world.agents.release(&thread());
    assert!(world.agents.running(&thread()).is_none());

    let second_surface = Surface::default();
    let end2 = within(
        "cold reopen with newly supplied rules",
        world.serve_with(
            &second_surface,
            json!({ "role": "user", "content": "whoami" }),
            Some(stored_without_digest),
            Some("NEW-RULES"),
            "default",
            CancellationToken::new(),
            Turns::default(),
        ),
    )
    .await;
    let text2 = completed_text(&end2);
    assert!(text2.contains("resumed=false"), "cold reopen adding rules must open a fresh session: {text2}");
    assert!(text2.contains("append=NEW-RULES"), "fresh session must apply the newly supplied rules: {text2}");
    assert_eq!(world.logged("session/resume"), 0, "stale session without rules must not be resumed: {:?}", world.log());
    assert_eq!(world.logged("session/load"), 0, "stale session without rules must not be loaded: {:?}", world.log());
    let second_session = world.agents.running(&thread()).expect("fresh session");
    assert_eq!(second_session.prompt, Some(mixdog_acp::session::digest("NEW-RULES")));
}

/// Live User Bug #1: Built-in official Antigravity (Neon) preset enforces real context window caps (256k for
/// Gemini/Claude and the `default` route, 128k for gpt-oss), and a reading below the session's trigger raises no
/// notice.
#[tokio::test]
async fn antigravity_context_window_cap_enforced() {
    // Verify built-in Antigravity preset caps directly.
    let presets = mixdog_acp::preset::test_presets();
    let neon = presets.iter().find(|p| p.id == "antigravity").expect("official antigravity preset");
    assert!(!neon.quirks.fs_read_text_file, "official Neon preset must disable fs.readTextFile");
    assert_eq!(neon.quirks.effective_context_window("gemini-4-neon", 1_048_576), 256_000);
    assert_eq!(neon.quirks.effective_context_window("claude-opus-4-6", 1_000_000), 256_000);
    assert_eq!(neon.quirks.effective_context_window("gpt-oss-120b", 1_048_576), 128_000);
    assert_eq!(neon.quirks.effective_context_window_for("default", None, 1_048_576), 256_000);

    // End-to-end turn check on the real built-in official Neon preset (`World::official`) and `"default"` route:
    // fake agent reports used=196_000, size=1_048_576; the real preset caps 1M -> 256_000.
    let world = World::official(&[]);
    let surface = Surface::default();
    let end = world.ask(&surface, "cliff 196000 1048576", Turns::default()).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    let windows: Vec<HeaderChange> = surface
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Header(change) if change.set.contains_key("contextWindow") => Some(change),
            _ => None,
        })
        .collect();
    assert_eq!(windows.len(), 1, "{:?}", surface.events());
    assert_eq!(windows[0].set.get("contextWindow"), Some(&json!(256_000)), "reported 1M window capped to 256k on official default route");
    assert!(surface.notices().is_empty(), "a reading below the trigger is no notice: {:?}", surface.notices());
}

/// Neon `SharedServer` (`World::official`) initializes with `fs.readTextFile: false`, and `Agents::release_all` clears
/// remembered session grants so a reopened session does not inherit them.
#[tokio::test]
async fn neon_official_disables_fs_read_text_file_and_release_all_clears_grants() {
    let world = World::official(&[]);
    let surface = Surface::default();
    let end = world.ask(&surface, "whoami", Turns::default()).await;
    let text = completed_text(&end);
    assert!(text.contains("read=false"), "shared/official Neon server must initialize with fs.readTextFile=false: {text}");

    let session = world.agents.running(&thread()).expect("running session");
    let key = mixdog_tools::policy::GrantKey::tool("antigravity:demo").expect("grant key");
    session.grants.lock().unwrap().insert(key.clone());
    assert!(session.grants.lock().unwrap().contains(&key));
    world.agents.release_all();
    assert!(world.agents.running(&thread()).is_none(), "release_all drops running sessions");

    // Reopen a fresh session on the same thread and prove it does NOT inherit the old grant.
    let surface2 = Surface::default();
    let end2 = world.ask(&surface2, "whoami", Turns::default()).await;
    assert!(matches!(end2, TurnEnd::Completed { .. }), "{end2:?}");
    let reopened = world.agents.running(&thread()).expect("reopened session");
    assert!(!reopened.grants.lock().unwrap().contains(&key), "reopened session must not inherit grants cleared by release_all");
}

/// An idle-unloaded worker keeps its open ACP session so its next turn continues on it without `session/resume`,
/// `session/load`, or a new session; releasing it (close, cleanup, park, or delete) exits the process cleanly.
#[tokio::test]
async fn idle_unloaded_worker_reuses_open_acp_session_without_reopen_and_closes_on_release() {
    for shared in [false, true] {
        let world = if shared { World::official(&[]) } else { World::new(&[]) };
        if !shared {
            world.checked().await;
        }
        let surface1 = Surface::default();
        let end1 = world.serve(&surface1, json!({ "role": "user", "content": "whoami" }), None, "default", CancellationToken::new()).await;
        assert!(completed_text(&end1).starts_with("session=sess-1"), "shared={shared}: {end1:?}");
        let opens_after_first = world.logged("session/new");
        let resumes_after_first = world.logged("session/resume");
        let loads_after_first = world.logged("session/load");
        assert!(world.agents.running(&thread()).is_some(), "shared={shared}: ACP session stays open while Mixdog state is unloaded");

        // Next turn after Mixdog idle-unloaded and reloaded the worker's header (carrying `stored = sess-1`).
        let surface2 = Surface::default();
        let end2 = world.serve(&surface2, json!({ "role": "user", "content": "whoami" }), Some("sess-1"), "default", CancellationToken::new()).await;
        assert!(completed_text(&end2).starts_with("session=sess-1"), "shared={shared}: {end2:?}");
        assert_eq!(world.logged("session/new"), opens_after_first, "shared={shared}: no new ACP session on follow-up turn");
        assert_eq!(world.logged("session/resume"), resumes_after_first, "shared={shared}: no session/resume on follow-up turn");
        assert_eq!(world.logged("session/load"), loads_after_first, "shared={shared}: no session/load on follow-up turn");

        // Releasing the worker (close, cleanup, park, or thread delete) closes its ACP session and leaves no orphan process.
        world.agents.release(&thread());
        assert!(world.agents.running(&thread()).is_none(), "shared={shared}: release drops the ACP session");
        world.all_exited().await;
    }
}

/// Core shutdown (`Agents::shutdown`) ends every still-open per-session and shared ACP process (including sessions
/// whose Mixdog runtime was already idle-unloaded), waits for them to exit, and refuses subsequent opens.
#[tokio::test]
async fn shutdown_ends_idle_per_session_and_shared_acp_processes_without_orphans() {
    for shared in [false, true] {
        let world = if shared { World::official(&[]) } else { World::new(&[]) };
        if !shared {
            world.checked().await;
        }
        let surface = Surface::default();
        let end = world.serve(&surface, json!({ "role": "user", "content": "whoami" }), None, "default", CancellationToken::new()).await;
        assert!(completed_text(&end).starts_with("session=sess-1"), "shared={shared}: {end:?}");
        assert!(world.agents.running(&thread()).is_some(), "shared={shared}: session running before shutdown");

        within("shutdown", world.agents.shutdown()).await;
        assert!(world.agents.running(&thread()).is_none(), "shared={shared}: shutdown drains running sessions");
        assert!(
            world.processes.list().iter().all(|process| process.exit.is_some()),
            "shared={shared}: shutdown waits for every ACP process to exit without orphans: {:?}",
            world.processes.list()
        );
        let late = world.agents.session(&thread(), &world.preset, world.cwd(), None, None).await;
        assert!(matches!(late, Err(Refusal::Closed)), "shared={shared}: open after shutdown is refused: {:?}", late.err());
    }
}

/// When an ACP session passes the session's compaction trigger on its capped 256k window mid-turn, Mixdog cancels the old
/// session before the next tool round runs, summarizes via Mixdog compaction, opens a fresh session with Mixdog's
/// rules and summary, records the fresh session id, and completes the turn with zero agent self-compaction.
#[tokio::test]
async fn mid_turn_compaction_rolls_over_to_fresh_session_before_next_tool_round() {
    let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read")]));
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("MIXDOG_MID_TURN_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };

    let end = world.ask(&surface, "midcompact 260687 1048576 read shell", turns).await;
    let (text, tool_calls) = match &end {
        TurnEnd::Completed { text, tool_calls, .. } => (text.as_str(), *tool_calls),
        other => panic!("expected TurnEnd::Completed after mid-turn rollover, got {other:?}"),
    };
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "Mixdog mid-turn compaction must fire once");
    assert_eq!(tool_calls, 2, "accumulated tool_calls across old (read) + fresh (read) sessions");
    assert!(text.contains("session=sess-1"), "fresh session on retired-and-restarted server must answer continuation: {text}");
    assert!(text.contains("resumed=false"), "rollover must open a fresh session, not resume: {text}");
    assert_eq!(world.logged("start acp"), 2, "rollover on !closes server must retire old server instead of leaking its harness: {:?}", world.log());
    assert!(text.contains("append=RULES"), "fresh session must receive session-start rules: {text}");
    assert!(text.contains("MIXDOG_MID_TURN_SUMMARY"), "fresh session lead must carry Mixdog's summary: {text}");

    let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
    assert_eq!(ran_tools, vec!["read".to_owned(), "read".to_owned()], "round-2 shell tool on old session must never run");

    let log = world.log();
    assert!(log.iter().any(|line| line == "round2-refused"), "old session round-2 tool call must be refused: {log:?}");
    assert!(!log.iter().any(|line| line == "self-compact"), "agent self-compaction must never occur: {log:?}");

    let events = surface.events();
    assert!(events.iter().any(|e| matches!(e, Event::Stage(s) if s == "compacting")), "compacting stage emitted: {events:?}");
    assert!(events.iter().any(|e| matches!(e, Event::Compact(CompactStatus::Compacted))), "Compacted event emitted: {events:?}");
    assert!(
        !format!("{text} {events:?}").contains("cancelled by the client"),
        "the agent's answer to Mixdog's own cancel is no part of the turn: {text} {events:?}"
    );
    let recorded_sessions: Vec<String> = events
        .iter()
        .filter_map(|e| match e {
            Event::Header(change) => change.set.get(SESSION_KEY)?.get("sessionId")?.as_str().map(str::to_owned),
            _ => None,
        })
        .collect();
    assert_eq!(recorded_sessions.len(), 2, "SESSION_KEY updated for fresh rollover session: {recorded_sessions:?}");
}

/// The agent's session the conversation's header names once `surface`'s turn ended.
fn recorded(surface: &Surface) -> Stored {
    let record = surface
        .events()
        .into_iter()
        .filter_map(|event| match event {
            Event::Header(change) => change.set.get(SESSION_KEY).cloned(),
            _ => None,
        })
        .last()
        .expect("the turn recorded its agent's session");
    Stored { session_id: record["sessionId"].as_str().expect("the session's id").to_owned(), prompt: record["prompt"].as_str().map(str::to_owned) }
}

/// A summary the turn stores (a compaction before the turn or in it, or the hand-over of the conversation to a new session)
/// rebuilds Mixdog's prompt, and the next turn is asked with the rebuilt prompt, in the session's folder as it stands then,
/// which a workspace move during the turn changed: the session that goes on from the summary is opened under that prompt
/// in that folder, so the next turn goes on in that session, still running or reopened once its process is gone, and
/// nothing is summarized again.
#[tokio::test]
async fn the_turn_after_a_summary_goes_on_in_the_session_opened_on_it() {
    const SUMMARY: &str = "EARLIER_SUMMARY";
    for case in ["before the turn", "mid-turn", "hand-over"] {
        for moved in [false, true] {
            for released in [false, true] {
                let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read")]));
                let worktree = world.dir.path().join("worktree");
                #[allow(clippy::disallowed_methods, reason = "a test makes the folder the session moves to")]
                std::fs::create_dir_all(&worktree).expect("the worktree");
                let live_cwd = moved.then(|| AbsPath::new(&worktree).expect("an absolute worktree"));
                let next_cwd = live_cwd.clone().unwrap_or_else(|| world.cwd());
                let surface = Surface::default();
                let end = match case {
                    "before the turn" => {
                        let due = Some(mixdog_acp::runs::Due { used: 900, trigger: 800 });
                        let turns = Turns { summary: Some(Ok(SUMMARY)), due, rebuilt: Some("REBUILT"), live_cwd, ..Turns::default() };
                        let input = json!({ "role": "user", "content": "whoami" });
                        within(case, world.serve_with(&surface, input, Some(held("sess-9")), Some("RULES"), "default", CancellationToken::new(), turns)).await
                    }
                    "mid-turn" => {
                        let turns = Turns {
                            mid_turn_summary: Some(Ok(SUMMARY)),
                            calls: Some(tools.calls(&surface)),
                            auto_compact: true,
                            rebuilt: Some("REBUILT"),
                            live_cwd,
                            ..Turns::default()
                        };
                        world.ask(&surface, "midcompact 260687 1048576 read shell", turns).await
                    }
                    _ => world.ask(&surface, "whoami", Turns { summary: Some(Ok(SUMMARY)), rebuilt: Some("REBUILT"), live_cwd, ..Turns::default() }).await,
                };
                let said = completed_text(&end);
                let at = format!("{case}, moved={moved}, released={released}");
                assert!(
                    said.contains(SUMMARY) && said.contains("append=REBUILT"),
                    "{at}: the session that goes on from the summary holds the rebuilt prompt: {said}"
                );
                assert_eq!(world.agents.running(&thread()).expect("the session's agent").cwd, next_cwd, "{at}: it is opened in the session's folder");
                let stored = recorded(&surface);
                let (opened, resumed) = (world.logged("session/new"), world.logged("session/resume"));
                if released {
                    world.agents.release(&thread());
                }

                let next = Surface::default();
                let hand_overs = Arc::new(AtomicUsize::new(0));
                let turns = Turns { summary: Some(Ok("SECOND_SUMMARY")), hand_over_calls: Some(hand_overs.clone()), cwd: Some(next_cwd), ..Turns::default() };
                let input = json!({ "role": "user", "content": "whoami" });
                let end =
                    within("the next turn", world.serve_with(&next, input, Some(stored.clone()), Some("REBUILT"), "default", CancellationToken::new(), turns))
                        .await;
                let said = completed_text(&end);
                assert!(said.starts_with(&format!("session={} ", stored.session_id)), "{at}: the next turn goes on in {stored:?}: {said}");
                assert_eq!(world.logged("session/new"), opened, "{at}: the next turn opens no session: {:?}", world.log());
                if !released {
                    assert_eq!(world.logged("session/resume"), resumed, "{at}: the next turn goes on in the running session: {:?}", world.log());
                }
                assert_eq!(hand_overs.load(Ordering::SeqCst), 0, "{at}: nothing is summarized again");
            }
        }
    }
}

/// Regression (3): when rebuilding Mixdog's system prompt fails after a compaction/summary is stored,
/// the turn fails without opening a fresh session or sending any request under pre-compaction rules,
/// matching an ordinary session (`mixdog-agent/tests/it/run_loop.rs`).
#[tokio::test]
async fn failed_prompt_rebuild_after_summary_fails_turn_without_sending_request() {
    const SUMMARY: &str = "EARLIER_SUMMARY";
    const ERR: &str = "the prompt could not be composed";
    for case in ["before the turn", "mid-turn", "hand-over"] {
        let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read")]));
        let surface = Surface::default();
        let end = match case {
            "before the turn" => {
                let due = Some(mixdog_acp::runs::Due { used: 900, trigger: 800 });
                let turns = Turns { summary: Some(Ok(SUMMARY)), due, rebuilt_error: Some(ERR), ..Turns::default() };
                let input = json!({ "role": "user", "content": "whoami" });
                within(case, world.serve_with(&surface, input, Some(held("sess-9")), Some("OLD_RULES"), "default", CancellationToken::new(), turns)).await
            }
            "mid-turn" => {
                let turns = Turns {
                    mid_turn_summary: Some(Ok(SUMMARY)),
                    calls: Some(tools.calls(&surface)),
                    auto_compact: true,
                    rebuilt_error: Some(ERR),
                    ..Turns::default()
                };
                world.ask(&surface, "midcompact 260687 1048576 read shell", turns).await
            }
            _ => world.ask(&surface, "whoami", Turns { summary: Some(Ok(SUMMARY)), rebuilt_error: Some(ERR), ..Turns::default() }).await,
        };
        assert!(
            matches!(
                &end,
                TurnEnd::Failed { message, reported: false, notice: Some(n), .. }
                    if message.contains(ERR)
                        && n.code == "acp-prompt-rebuild-failed"
                        && n.detail.as_deref() == Some(ERR)
            ),
            "{case}: turn must fail with coded acp-prompt-rebuild-failed notice, got {end:?}"
        );
        match case {
            "before the turn" => {
                assert_eq!(world.logged("session/new"), 0, "{case}: no fresh session opened under pre-compaction rules: {:?}", world.log());
                assert_eq!(world.logged("session/prompt"), 0, "{case}: no request sent under pre-compaction rules: {:?}", world.log());
                assert!(
                    surface.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::Compacted))),
                    "{case}: compaction record must still be emitted: {:?}",
                    surface.events()
                );
            }
            "mid-turn" => {
                assert_eq!(world.logged("session/new"), 1, "{case}: no fresh session opened after mid-turn compaction: {:?}", world.log());
                assert_eq!(world.logged("session/prompt"), 1, "{case}: no post-compaction request sent under pre-compaction rules: {:?}", world.log());
                assert!(
                    surface.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::Compacted))),
                    "{case}: mid-turn compaction record must still be emitted: {:?}",
                    surface.events()
                );
            }
            _ => {
                assert_eq!(world.logged("session/prompt"), 0, "{case}: no request sent under pre-compaction rules: {:?}", world.log());
            }
        }
    }
}

/// Regression: after a failed reopen (stored session A unavailable, B opened, summary stored,
/// prompt rebuild fails, B closed), the next turn must NEVER load A or skip the stored summary,
/// even if A becomes loadable again or a stale header still names A alongside an undelivered summary.
#[tokio::test]
async fn failed_reopen_after_summary_never_reloads_old_session_or_skips_stored_summary() {
    const SUMMARY: &str = "STORED_HANDOFF_SUMMARY";
    const ERR: &str = "the prompt could not be composed";
    let world = World::official(&[("FAKE_AGENT_REJECT_LOAD", "sess-A")]);
    let surface = Surface::default();

    // Turn 1: stored header names `sess-A`, reopen fails -> B opens -> hand_over stores summary ->
    // prompt rebuild fails (`after_summary` returns Err) -> B closes and `SESSION_KEY` (`sess-A`) is unset.
    let end1 = within(
        "failed reopen + rebuild",
        world.serve_with(
            &surface,
            json!({ "role": "user", "content": "turn 1" }),
            Some(held("sess-A")),
            Some("OLD_RULES"),
            "default",
            CancellationToken::new(),
            Turns { summary: Some(Ok(SUMMARY)), rebuilt_error: Some(ERR), ..Turns::default() },
        ),
    )
    .await;
    assert!(
        matches!(
            &end1,
            TurnEnd::Failed { message, reported: false, notice: Some(n), .. }
                if message.contains(ERR) && n.code == "acp-prompt-rebuild-failed" && n.detail.as_deref() == Some(ERR)
        ),
        "{end1:?}"
    );
    assert!(
        surface.headers().iter().any(|change| change.unset.iter().any(|k| k == SESSION_KEY)),
        "failed after_summary must unset stale SESSION_KEY naming sess-A: {:?}",
        surface.headers()
    );
    assert_eq!(world.logged("session/prompt"), 0, "failed rebuild must not send any prompt: {:?}", world.log());

    // Turn 2: even if a stale header still carries `sess-A` alongside an undelivered stored summary
    // (`has_undelivered_summary() == true`) on an agent that WOULD gladly load `sess-A`, `runs.rs`
    // clears `SESSION_KEY` first and opens a fresh session carrying `STORED_HANDOFF_SUMMARY`!
    let world2 = World::official(&[]);
    let surface2 = Surface::default();
    let end2 = within(
        "next turn with undelivered summary",
        world2.serve_with(
            &surface2,
            json!({ "role": "user", "content": "whoami" }),
            Some(held("sess-A")),
            Some("NEW_RULES"),
            "default",
            CancellationToken::new(),
            Turns { summary: Some(Ok(SUMMARY)), undelivered_summary: true, ..Turns::default() },
        ),
    )
    .await;
    let text2 = completed_text(&end2);
    assert!(text2.contains(SUMMARY), "next turn must never skip stored summary: {text2}");
    assert_eq!(world2.logged("session/load"), 0, "next turn must never reload stale sess-A when summary is undelivered: {:?}", world2.log());
    assert!(
        surface2.headers().iter().any(|change| change.unset.iter().any(|k| k == SESSION_KEY)),
        "undelivered summary guard must unset stale SESSION_KEY before opening: {:?}",
        surface2.headers()
    );
}

/// A hand-over's summary whose fold moves the session's tools and not its prompt (a tool the session loaded joins the ones
/// its requests define), for an agent that reads the tools once as its session opens: the session opened before it was
/// listed the tools the fold replaced, so it is opened again and listed the folded ones, and the next turn goes on in it
/// with nothing summarized again.
#[tokio::test]
async fn a_hand_over_whose_fold_moves_only_the_tools_leaves_the_session_the_next_turn_goes_on_in() {
    let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_LISTS_AT_OPEN", "1")]));
    let surface = Surface::default();
    let folded = tools.lists_deferred.clone();
    let on_summary: Arc<dyn Fn() + Send + Sync> = Arc::new(move || folded.store(true, Ordering::SeqCst));
    let end = world.ask(&surface, "whoami", Turns { summary: Some(Ok("EARLIER_SUMMARY")), on_summary: Some(on_summary), ..Turns::default() }).await;
    assert!(completed_text(&end).contains("EARLIER_SUMMARY"), "{end:?}");
    let stored = recorded(&surface);
    let opened = world.logged("session/new");

    let next = Surface::default();
    let hand_overs = Arc::new(AtomicUsize::new(0));
    let turns = Turns { summary: Some(Ok("SECOND_SUMMARY")), hand_over_calls: Some(hand_overs.clone()), ..Turns::default() };
    let input = json!({ "role": "user", "content": "whoami" });
    let end = within("the next turn", world.serve_with(&next, input, Some(stored.clone()), Some("RULES"), "default", CancellationToken::new(), turns)).await;
    let said = completed_text(&end);
    assert!(said.starts_with(&format!("session={} ", stored.session_id)), "the next turn goes on in {stored:?}: {said}");
    assert_eq!(world.logged("session/new"), opened, "the next turn opens no session: {:?}", world.log());
    assert_eq!(hand_overs.load(Ordering::SeqCst), 0, "nothing is summarized again");
}

/// The session compacts before a turn as a provider's session does before a request: once the context the last turn left
/// and what the turn's message adds reach the trigger, though the context alone is below it. The message adds what its
/// prompt carries: a paste the session stored is sent as its text, and adds that. A message that leaves the context below
/// the trigger is sent in the session as it is.
#[tokio::test]
async fn a_turn_whose_message_would_reach_the_trigger_compacts_before_it_is_sent() {
    let long = json!(format!("whoami {}", "padding ".repeat(400)));
    let pasted = json!([{ "type": "text", "attachmentRef": "paste", "filename": "paste.txt" }, { "type": "text", "text": "whoami" }]);
    for (case, content, compacts) in [("a long message", long, true), ("a long paste", pasted, true), ("a short message", json!("whoami"), false)] {
        let world = World::official(&[]);
        let surface = Surface::default();
        let turns =
            Turns { summary: Some(Ok("EARLIER_SUMMARY")), auto_compact: true, last_context_tokens: Some(900), context_window: Some(1_000), ..Turns::default() };
        let input = json!({ "role": "user", "content": content });
        let end = within("the turn", world.serve_with(&surface, input, Some(held("sess-9")), Some("RULES"), "default", CancellationToken::new(), turns)).await;
        let said = completed_text(&end);
        assert_eq!(said.contains("EARLIER_SUMMARY"), compacts, "{case}: the turn's agent session starts on the summary only then: {said}");
        assert_eq!(said.starts_with("session=sess-9 "), !compacts, "{case}: the stored session goes on only when nothing is compacted: {said}");
    }
}

/// A stop pressed while the hand-over closes the session it replaces, and the agent never answers the close, ends the
/// turn there: the session is not opened again, its process ends, and the conversation names no agent session.
#[tokio::test]
async fn a_stop_while_the_hand_over_closes_the_session_it_replaces_ends_the_turn_and_leaves_no_session() {
    // The agent holds the close of the session opened under the prompt the hand-over replaces, and no other.
    let world = World::new(&[("FAKE_AGENT_HOLDS_CLOSE", "RULES")]);
    let surface = Surface::default();
    let cancel = CancellationToken::new();
    let turns = Turns { summary: Some(Ok("EARLIER_SUMMARY")), rebuilt: Some("REBUILT"), ..Turns::default() };
    let input = json!({ "role": "user", "content": "whoami" });
    let running = world.serve_with(&surface, input, None, Some("RULES"), "default", cancel.clone(), turns);
    let stop = async {
        world.logs("held session/close").await;
        let handle = world.agents.running(&thread()).expect("the session being closed").connection.handle().clone();
        cancel.cancel();
        handle
    };
    let (end, handle) = within("the stop", async { tokio::join!(running, stop) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    world.exited(&handle).await;
    assert!(world.agents.running(&thread()).is_none(), "no session is left open for the thread");
    let recorded = surface.events().into_iter().any(|event| matches!(event, Event::Header(change) if change.set.contains_key(SESSION_KEY)));
    assert!(!recorded, "the conversation names no agent session: {:?}", surface.events());
}

/// A stop pressed while the hand-over reads the session's tools, to tell whether the next turn goes on in the session, ends
/// the turn there: the session is not opened again, its process ends, and the conversation names no agent session.
#[tokio::test]
async fn a_stop_while_the_hand_over_reads_the_sessions_tools_ends_the_turn_and_leaves_no_session() {
    // The agent reads the tools as its session opens, so the hand-over compares them; the reading after the summary is
    // stored never ends.
    let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_LISTS_AT_OPEN", "1")]));
    let surface = Surface::default();
    let cancel = CancellationToken::new();
    let holds = tools.holds_listing.clone();
    let on_summary: Arc<dyn Fn() + Send + Sync> = Arc::new(move || holds.store(true, Ordering::SeqCst));
    let turns = Turns { summary: Some(Ok("EARLIER_SUMMARY")), on_summary: Some(on_summary), ..Turns::default() };
    let input = json!({ "role": "user", "content": "whoami" });
    let running = world.serve_with(&surface, input, None, Some("RULES"), "default", cancel.clone(), turns);
    let stop = async {
        tools.listing_held.cancelled().await;
        let handle = world.agents.running(&thread()).expect("the session being compared").connection.handle().clone();
        cancel.cancel();
        handle
    };
    let (end, handle) = within("the stop", async { tokio::join!(running, stop) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    world.exited(&handle).await;
    assert!(world.agents.running(&thread()).is_none(), "no session is left open for the thread");
    let recorded = surface.events().into_iter().any(|event| matches!(event, Event::Header(change) if change.set.contains_key(SESSION_KEY)));
    assert!(!recorded, "the conversation names no agent session: {:?}", surface.events());
}

/// An agent that takes a changed prompt on a reopen (`Quirks::reopen_takes_prompt`) goes on in its session when Mixdog's
/// prompt changed, running or reopened once its process is gone: the session is reopened under the new prompt and
/// nothing is handed over. The shipped presets do not take one, and open a new session for it
/// (`reused_session_with_changed_rules_digest_reopens_and_applies_new_rules`).
#[tokio::test]
async fn an_agent_that_takes_a_changed_prompt_on_a_reopen_goes_on_in_its_session_under_it() {
    for released in [false, true] {
        let world = World::build(&[], |preset, _| preset.quirks.reopen_takes_prompt = true);
        let first = Surface::default();
        let input = json!({ "role": "user", "content": "whoami" });
        let end =
            within("the first turn", world.serve_with(&first, input.clone(), None, Some("RULES-V1"), "default", CancellationToken::new(), Turns::default()))
                .await;
        assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
        let stored = recorded(&first);
        let opened = world.logged("session/new");
        if released {
            world.agents.release(&thread());
        }

        let hand_overs = Arc::new(AtomicUsize::new(0));
        let turns = Turns { summary: Some(Ok("SUMMARY")), hand_over_calls: Some(hand_overs.clone()), ..Turns::default() };
        let next = Surface::default();
        let end = within(
            "the changed prompt's turn",
            world.serve_with(&next, input, Some(stored.clone()), Some("RULES-V2"), "default", CancellationToken::new(), turns),
        )
        .await;
        let said = completed_text(&end);
        assert!(said.starts_with(&format!("session={} resumed=true ", stored.session_id)), "released={released}: the session goes on, reopened: {said}");
        assert!(said.contains("append=RULES-V2"), "released={released}: under the new prompt: {said}");
        assert_eq!(world.logged("session/new"), opened, "released={released}: no session is opened: {:?}", world.log());
        assert_eq!(hand_overs.load(Ordering::SeqCst), 0, "released={released}: nothing is handed over");
        assert_eq!(recorded(&next).prompt, Some(mixdog_acp::session::digest("RULES-V2")), "released={released}: the conversation records the new prompt");
    }
}

/// If `usage_update` crosses the trigger while a Mixdog tool call is already in flight, Mixdog lets the in-flight tool
/// finish and commit its result row to the transcript, then refuses its MCP answer after `session/cancel` so the old
/// session cannot start another LLM round, compacts, and continues on a fresh session.
#[tokio::test]
async fn mid_turn_compaction_waits_for_in_flight_tool_to_commit_before_rolling_over() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("INFLIGHT_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };

    // The agent reports its context once `slow` runs; `slow` ends once the turn has read that report.
    let release = async {
        surface.until_context(260_687).await;
        tools.release.add_permits(1);
    };
    let (end, ()) = tokio::join!(world.ask(&surface, "inflightcompact 260687 1048576 slow", turns), release);

    let text = completed_text(&end);
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction fires once after in-flight tool commits");
    assert!(text.contains("resumed=false"), "fresh session continued turn: {text}");
    assert_eq!(world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", world.log());
    assert!(text.contains("INFLIGHT_SUMMARY"), "fresh session received Mixdog summary: {text}");

    let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
    assert_eq!(ran_tools, vec![SLOW.to_owned()], "in-flight slow tool ran to completion");
    let committed_tool = surface.events().into_iter().any(|e| match e {
        Event::Commit(item) => item.body.get("role").and_then(Value::as_str) == Some("tool"),
        _ => false,
    });
    assert!(committed_tool, "in-flight tool result row must be committed before rollover");

    let log = world.log();
    assert!(log.iter().any(|line| line == "inflight-refused"), "old session must receive refused MCP answer after cancel: {log:?}");
    assert!(!log.iter().any(|line| line == "self-compact"), "old session must not self-compact: {log:?}");
}

/// Regression: the compaction is decided for the agent's next request, not after it. A reading one token under the
/// trigger plus the tool answer about to be handed reaches it, so the answer is never handed and the session rolls
/// over before the agent can make a request over its window; the same answer on a context far under the trigger is
/// handed and nothing is compacted.
#[tokio::test]
async fn a_tool_answer_that_would_take_the_next_request_over_the_trigger_compacts_before_it_is_handed() {
    for (used, compacts) in [(255_999_u64, 1), (1_000, 0)] {
        let (world, tools) = handing_in(World::official(&[]));
        let surface = Surface::default();
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns {
            summary: Some(Ok("ESTIMATE_SUMMARY")),
            calls: Some(tools.calls(&surface)),
            auto_compact: true,
            mid_turn_compacts: Some(mid_compacts.clone()),
            ..Turns::default()
        };
        let release = async {
            surface.until_context(used).await;
            tools.release.add_permits(1);
        };
        let prompt = format!("inflightcompact {used} 1048576 slow");
        let (end, ()) = tokio::join!(world.ask(&surface, &prompt, turns), release);
        let text = completed_text(&end);
        let log = world.log();
        assert_eq!(mid_compacts.load(Ordering::SeqCst), compacts, "used={used}: {log:?}");
        assert_eq!(log.iter().any(|line| line == "inflight-refused"), compacts == 1, "used={used}: {log:?}");
        assert_eq!(text.contains("ESTIMATE_SUMMARY"), compacts == 1, "used={used}: {text}");
    }
}

/// A high `usage_update` followed immediately by `end_turn` does not trigger a spurious mid-turn rollover, and the
/// very next turn compacts via Mixdog pre-turn (using the capped window cliff even with a persisted 1M header window)
/// instead of resuming the bloated session.
#[tokio::test]
async fn high_usage_at_turn_end_does_not_roll_over_mid_turn_and_compacts_before_next_turn() {
    let world = World::official(&[]);
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let surface1 = Surface::default();
    let turns1 = Turns { summary: Some(Ok("SHOULD_NOT_RUN_MID_TURN")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };
    let end1 = world.ask(&surface1, "cliff 260687 1048576", turns1).await;
    assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "turn ending right after usage_update must not roll over mid-turn");

    // Next turn arrives with persisted lastContextTokens=260_687 and stale 1M contextWindow: pre-turn compaction fires.
    let surface2 = Surface::default();
    let turns2 = Turns {
        summary: Some(Ok("PRE_TURN_MIXDOG_SUMMARY")),
        auto_compact: true,
        last_context_tokens: Some(260_687),
        context_window: Some(1_048_576),
        ..Turns::default()
    };
    let end2 = within(
        "pre-turn compaction turn",
        world.serve_with(
            &surface2,
            json!({ "role": "user", "content": "whoami" }),
            Some(held("sess-1")),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns2,
        ),
    )
    .await;
    let text2 = completed_text(&end2);
    assert_eq!(world.logged("start acp"), 2, "pre-turn compaction retires old !closes server: {:?}", world.log());
    assert!(text2.contains("resumed=false"), "pre-turn compaction must not resume bloated sess-1: {text2}");
    assert!(text2.contains("PRE_TURN_MIXDOG_SUMMARY"), "fresh session must receive Mixdog pre-turn summary: {text2}");
    assert!(
        surface2.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::Compacted))),
        "pre-turn Compacted event emitted: {:?}",
        surface2.events()
    );
}

#[tokio::test]
async fn mid_turn_summary_timeout_emits_coded_notice_without_raw_error_in_text() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let turns = Turns {
        mid_turn_summary: Some(Err("The operation was aborted due to timeout")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        ..Turns::default()
    };
    let end = world.ask(&surface, "midcompact 260687 1048576 read shell", turns).await;
    assert!(completed_text(&end).contains("session=sess-1"), "turn continues on the current session: {end:?}");
    let coded = surface.coded_notices();
    let (text, payload) = coded
        .iter()
        .find(|(_, payload)| payload.code == "acp-mid-turn-summary-failed")
        .unwrap_or_else(|| panic!("expected coded mid-turn summary notice, got {coded:?}"));
    assert_eq!(payload.params.get("agent").map(String::as_str), Some(world.preset.label.as_str()));
    assert_eq!(payload.params.get("reason").map(String::as_str), Some("timeout"));
    assert_eq!(payload.detail.as_deref(), Some("The operation was aborted due to timeout"));
    assert!(!text.contains("The operation was aborted due to timeout"), "raw error must stay in detail, not text: {text}");
    assert!(text.contains("(timed out)"), "English fallback names the classified reason: {text}");
}

/// Mid-turn compaction failure emits `CompactStatus::Failed` and a visible warning notice, keeps the old session
/// running without replacing it, and finishes the turn; user cancellation during mid-turn compaction returns
/// `TurnEnd::Interrupted`, ends the old session, and settles progress to `"done"`.
#[tokio::test]
async fn mid_turn_compaction_failure_and_cancellation_stop_cleanly() {
    // 1. Compactor error during mid-turn rollover keeps the old session and continues the turn.
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let (progress1, watched1) = tokio::sync::watch::channel(mixdog_core_run::run_host::progress::RunProgress::default());
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        mid_turn_summary: Some(Err("compactor unavailable")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        progress: Some(progress1),
        ..Turns::default()
    };
    let end = world.ask(&surface, "midcompact 260687 1048576 read shell", turns).await;
    let text = completed_text(&end);
    assert!(text.contains("session=sess-1"), "turn must continue and finish on the original session: {text}");
    assert_eq!(world.logged("start acp"), 1, "failed mid-turn compaction must not replace the server tree: {:?}", world.log());
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "compaction must run once and not storm");
    assert!(
        surface.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::Failed))),
        "CompactStatus::Failed emitted on error: {:?}",
        surface.events()
    );
    assert!(
        surface
            .coded_notices()
            .iter()
            .any(|(_, payload)| { payload.code == "acp-mid-turn-summary-failed" && payload.detail.as_deref() == Some("compactor unavailable") }),
        "visible coded warning notice emitted on compaction error: {:?}",
        surface.coded_notices()
    );
    assert_eq!(surface.0.final_commits.lock().unwrap().len(), 1, "final reply must be saved exactly once");
    assert_eq!(watched1.borrow().stage().as_deref(), Some("done"), "progress must settle to done when turn continues and completes");

    // 2. Cancellation while `compact_mid_turn` is running.
    let (world2, tools2) = handing_in(World::official(&[]));
    let surface2 = Surface::default();
    let cancel = CancellationToken::new();
    let (progress2, watched2) = tokio::sync::watch::channel(mixdog_core_run::run_host::progress::RunProgress::default());
    let turns2 = Turns {
        stops_mid_turn_summary: Some(cancel.clone()),
        calls: Some(tools2.calls(&surface2)),
        auto_compact: true,
        progress: Some(progress2),
        ..Turns::default()
    };
    let end2 = within(
        "cancelled mid-turn compaction",
        world2.serve_with(
            &surface2,
            json!({ "role": "user", "content": "midcompact 260687 1048576 read shell" }),
            None,
            Some("RULES"),
            "default",
            cancel,
            turns2,
        ),
    )
    .await;
    assert!(matches!(end2, TurnEnd::Interrupted), "expected TurnEnd::Interrupted, got {end2:?}");
    assert!(world2.agents.running(&thread()).is_none(), "old agent session must be ended when cancelled mid-compaction: {:?}", world2.log());
    assert_eq!(watched2.borrow().stage().as_deref(), Some("done"), "progress must settle to done on cancel during compaction");

    // 3. Cancellation racing with `compact_mid_turn` returning an error still ends the old session without emitting Failed.
    let (world3, tools3) = handing_in(World::official(&[]));
    let surface3 = Surface::default();
    let cancel3 = CancellationToken::new();
    *surface3.0.stops_on_stage.lock().unwrap() = Some(("requesting", cancel3.clone()));
    let (progress3, watched3) = tokio::sync::watch::channel(mixdog_core_run::run_host::progress::RunProgress::default());
    let turns3 = Turns {
        mid_turn_summary: Some(Err("the summary could not be stored: Cancelled")),
        calls: Some(tools3.calls(&surface3)),
        auto_compact: true,
        progress: Some(progress3),
        ..Turns::default()
    };
    let end3 = within(
        "cancel racing with mid-turn compaction error",
        world3.serve_with(
            &surface3,
            json!({ "role": "user", "content": "midcompact 260687 1048576 read shell" }),
            None,
            Some("RULES"),
            "default",
            cancel3,
            turns3,
        ),
    )
    .await;
    assert!(matches!(end3, TurnEnd::Interrupted), "expected TurnEnd::Interrupted, got {end3:?}");
    assert!(world3.agents.running(&thread()).is_none(), "old agent session must be ended when cancel races with compaction error: {:?}", world3.log());
    assert!(
        !surface3.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::Failed))),
        "cancelled compaction must not emit CompactStatus::Failed: {:?}",
        surface3.events()
    );
    assert_eq!(watched3.borrow().stage().as_deref(), Some("done"), "progress must settle to done when cancel races with compaction error");
}

/// Deterministic rollover guard: a fresh session whose first live `usage_update` is already at or over the trigger
/// does not roll over again in that turn; whereas a fresh session that starts below the trigger and later crosses it
/// still rolls over normally.
#[tokio::test]
async fn mid_turn_compaction_no_progress_guard_prevents_infinite_rollover() {
    // 1. Fresh session's first usage_update is already >= trigger -> disabled for remainder of turn (1 rollover).
    {
        let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_RECOMPACT", "260687 1048576")]));
        let surface = Surface::default();
        // The fresh session's `shell` call runs, and the session's gate asks the user about every `shell`.
        surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns {
            summary: Some(Ok("GUARDED_SUMMARY")),
            calls: Some(tools.calls(&surface)),
            auto_compact: true,
            mid_turn_compacts: Some(mid_compacts.clone()),
            ..Turns::default()
        };

        let end = world.ask(&surface, "midcompact 260687 1048576 read shell", turns).await;
        let text = completed_text(&end);
        assert!(text.contains("continued-after-guard"), "fresh session must finish without second rollover: {text}");
        assert_eq!(world.logged("start acp"), 2, "first rollover retired old !closes server: {:?}", world.log());
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "fresh session already over trigger must not roll over again");
        let log = world.log();
        assert!(log.iter().any(|line| line == "recompact-continued"), "fresh session's tool must run once rollover is disabled: {log:?}");
    }

    // 2. Fresh session starts below trigger (50_000), then crosses trigger (260_687) -> rolls over a second time.
    {
        let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_RECOMPACT", "50000 260687 1048576")]));
        let surface = Surface::default();
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns {
            summary: Some(Ok("SECOND_ROLLOVER_SUMMARY")),
            calls: Some(tools.calls(&surface)),
            auto_compact: true,
            mid_turn_compacts: Some(mid_compacts.clone()),
            ..Turns::default()
        };

        let end = world.ask(&surface, "midcompact 260687 1048576 read shell", turns).await;
        let text = completed_text(&end);
        assert!(text.contains("SECOND_ROLLOVER_SUMMARY"), "fresh session starting below trigger must roll over again on later crossing: {text}");
        assert_eq!(world.logged("start acp"), 3, "each rollover retires the old !closes server: {:?}", world.log());
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 2, "must roll over twice when fresh session started below trigger");
    }
}

/// Review 1: an open agent-owned tool call prevents rollover until it completes; while waiting for that quiet point,
/// a Mixdog tool request is answered normally (never deferred/refused), and once the agent call closes with its real
/// result Mixdog sends `session/cancel`, observes the prompt response, and rolls over cleanly.
#[tokio::test]
async fn mid_turn_compaction_waits_for_open_agent_tool_call_before_rolling_over() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("OPEN_AGENT_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };

    let end = world.ask(&surface, "openagentcompact 260687 1048576 read", turns).await;
    let text = completed_text(&end);
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction must fire once after open agent call finishes");
    assert!(text.contains("resumed=false"), "fresh session continued turn: {text}");
    assert_eq!(world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", world.log());
    assert!(text.contains("OPEN_AGENT_SUMMARY"), "fresh session received Mixdog summary: {text}");

    let tool_results: Vec<String> = surface
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Commit(item) if item.body.get("role").and_then(Value::as_str) == Some("tool") => Some(item.body.to_string()),
            _ => None,
        })
        .collect();
    assert!(
        tool_results.iter().any(|row| row.contains("BUILD_OK_REAL_RESULT")),
        "open agent call must commit its real result before rollover: {tool_results:?}"
    );
    let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
    assert_eq!(ran_tools, vec!["read".to_owned()], "Mixdog tool requested while agent call is open must run normally");

    let log = world.log();
    assert!(log.iter().any(|line| line == "open-agent-mixdog-ok"), "Mixdog tool must be answered while agent call is open: {log:?}");
    let done_idx = log.iter().position(|line| line == "open-agent-a1-completed").expect("a1 completed logged");
    let cancel_idx = log.iter().position(|line| line == "session/cancel").expect("session/cancel logged");
    assert!(done_idx < cancel_idx, "session/cancel ({cancel_idx}) must wait until a1 completes ({done_idx}): {log:?}");
}

/// An already-running (`in_progress`) agent-owned `tool_call` arriving after `usage_update` armed mid-turn compaction
/// is recorded (not dropped), allowed to finish and commit its real result, and then rolled over cleanly.
#[tokio::test]
async fn mid_turn_compaction_records_in_progress_agent_tool_call_started_after_usage_update() {
    let world = World::official(&[]);
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns { summary: Some(Ok("LATE_AGENT_SUMMARY")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };

    let end = world.ask(&surface, "lateagentcall 260687 1048576", turns).await;
    let text = completed_text(&end);
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction fires once after late in-progress call finishes");
    assert!(text.contains("resumed=false"), "fresh session continued turn: {text}");
    assert_eq!(world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", world.log());
    assert!(text.contains("LATE_AGENT_SUMMARY"), "fresh session received Mixdog summary: {text}");

    let commits: Vec<Value> = surface
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Commit(item) => Some(item.body),
            _ => None,
        })
        .collect();
    let has_call = commits.iter().any(|row| row.get("role").and_then(Value::as_str) == Some("assistant") && row.to_string().contains("echo late"));
    let has_real_result = commits.iter().any(|row| row.get("role").and_then(Value::as_str) == Some("tool") && row.to_string().contains("LATE_CALL_OUTPUT"));
    let has_placeholder = commits.iter().any(|row| row.to_string().contains("Context compacted; continuing in a fresh session."));
    assert!(has_call, "in-progress agent tool_call must be recorded, not dropped: {commits:?}");
    assert!(has_real_result, "in-progress agent tool_call must commit its real output before rollover: {commits:?}");
    assert!(!has_placeholder, "late in-progress agent call must not be closed with a placeholder: {commits:?}");
}

/// A permission request with no earlier `tool_call`, arriving after the context crossed the trigger at a quiet point,
/// opens its call's card as in any turn: the user answers it, the call commits its real result, and only then is
/// `session/cancel` sent and the turn rolled over.
#[tokio::test]
async fn mid_turn_compaction_opens_card_for_permission_without_prior_tool_call() {
    let world = World::official(&[]);
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns { summary: Some(Ok("CANCEL_ORDER_SUMMARY")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };

    let end = world.ask(&surface, "cancelorder 260687 1048576", turns).await;
    let text = completed_text(&end);
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction fires once");
    assert!(text.contains("resumed=false"), "fresh session continued turn: {text}");
    assert_eq!(world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", world.log());

    let log = world.log();
    assert!(log.iter().any(|line| line == "permission answered sess-1 selected"), "the user's approval must answer the permission: {log:?}");
    let done_idx = log.iter().position(|line| line == "pending-perm-p1-completed").unwrap_or_else(|| panic!("p1 must complete: {log:?}"));
    let cancel_idx = log.iter().position(|line| line == "session/cancel").unwrap_or_else(|| panic!("missing session/cancel in log: {log:?}"));
    assert!(done_idx < cancel_idx, "session/cancel ({cancel_idx}) must follow p1's completion ({done_idx}): {log:?}");

    let tool_rows: Vec<Value> = surface
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Commit(item) if item.body.get("role").and_then(Value::as_str) == Some("tool") => Some(item.body),
            _ => None,
        })
        .collect();
    assert!(
        tool_rows.iter().any(|row| row.to_string().contains("P1_APPROVED_RESULT") && row.get("toolKind").and_then(Value::as_str) == Some("normal")),
        "p1 keeps its real result: {tool_rows:?}"
    );
}

/// A rollover whose `session/cancel` the agent answers with an error leaves the agent's session behind: the header
/// stops naming it, its process ends, and the next turn opens a fresh session instead of resuming the one that holds
/// the refusal "Context compacted".
#[tokio::test]
async fn mid_turn_compaction_cancel_ending_in_agent_error_leaves_old_session_behind() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("SHOULD_NOT_COMPACT")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };

    let end = world.ask(&surface, "cancelerror 260687 1048576", turns).await;
    assert!(matches!(end, TurnEnd::Failed { .. }), "the agent's error fails the turn: {end:?}");
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "no rollover without the cancel's answer");
    let log = world.log();
    assert!(log.iter().any(|line| line == "cancel-error-refused"), "the Mixdog tool is refused as compacted after session/cancel: {log:?}");
    assert!(world.agents.running(&thread()).is_none(), "the left-behind session's process ended");

    let stored = surface.events().into_iter().fold(None, |stored, event| match event {
        Event::Header(change) if change.unset.iter().any(|key| key == SESSION_KEY) => None,
        Event::Header(change) => change.set.get(SESSION_KEY).and_then(|value| value["sessionId"].as_str()).map(held).or(stored),
        _ => stored,
    });
    assert_eq!(stored, None, "the header no longer names the left-behind session: {:?}", surface.events());

    let next = Surface::default();
    let end2 = within(
        "the next turn",
        world.serve_with(&next, json!({ "role": "user", "content": "whoami" }), stored, Some("RULES"), "default", CancellationToken::new(), Turns::default()),
    )
    .await;
    let text2 = completed_text(&end2);
    assert!(text2.contains("resumed=false") && text2.contains("loaded=false"), "the next turn opens a fresh session: {text2}");
    assert_eq!(world.logged("session/new"), 2, "the next turn opens a new session instead of reusing the left-behind one: {:?}", world.log());
}

/// A call the agent kept running from an earlier turn counts as open: crossing the trigger while it runs answers a
/// Mixdog tool as in any turn, and `session/cancel` waits until that call ends.
#[tokio::test]
async fn mid_turn_compaction_waits_for_call_kept_running_from_earlier_turn() {
    let (world, tools) = handing_in(World::official(&[]));
    let first = Surface::default();
    let end1 = within(
        "the first turn",
        world.serve_with(&first, json!({ "role": "user", "content": "keep" }), None, Some("RULES"), "default", CancellationToken::new(), Turns::default()),
    )
    .await;
    assert!(completed_text(&end1).contains("kept"), "{end1:?}");

    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("KEPT_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };
    let end = within(
        "the rollover turn",
        world.serve_with(
            &surface,
            json!({ "role": "user", "content": "keptcompact 260687 1048576" }),
            Some(held("sess-1")),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns,
        ),
    )
    .await;
    let text = completed_text(&end);
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction fires once the kept call ends");
    assert!(text.contains("resumed=false") && text.contains("KEPT_SUMMARY"), "fresh session continued turn: {text}");
    assert_eq!(world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", world.log());

    let log = world.log();
    assert!(log.iter().any(|line| line == "kept-mixdog-ok"), "the Mixdog tool runs while the kept call is open: {log:?}");
    let done_idx = log.iter().position(|line| line == "kept-call-completed").unwrap_or_else(|| panic!("kept call must complete: {log:?}"));
    let cancel_idx = log.iter().position(|line| line == "session/cancel").unwrap_or_else(|| panic!("missing session/cancel in log: {log:?}"));
    assert!(done_idx < cancel_idx, "session/cancel ({cancel_idx}) must wait for the kept call ({done_idx}): {log:?}");
    let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
    assert_eq!(ran_tools, vec!["read".to_owned()], "the Mixdog tool ran");
}

/// Defect caught: while a background call kept from an earlier turn holds `is_quiet()` false for the whole turn,
/// sealing and clearing `appended` across tool rounds and `usage_update`s must still run so already-reported tool
/// answers do not accumulate and trigger mid-turn compaction below the 256,000 limit when the background call ends.
#[tokio::test]
async fn non_quiet_turn_with_open_background_call_does_not_trigger_compaction_below_limit() {
    for mode in ["delayed", "early"] {
        let (world, tools) = handing_in(World::official(&[]));
        let first = Surface::default();
        let end1 = within(
            "the first turn",
            world.serve_with(&first, json!({ "role": "user", "content": "keep" }), None, Some("RULES"), "default", CancellationToken::new(), Turns::default()),
        )
        .await;
        assert!(completed_text(&end1).contains("kept"), "mode={mode}: {end1:?}");

        tools.release.add_permits(5);
        let surface = Surface::default();
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns {
            summary: Some(Ok("UNEXPECTED_COMPACTION")),
            calls: Some(tools.calls(&surface)),
            auto_compact: true,
            mid_turn_compacts: Some(mid_compacts.clone()),
            ..Turns::default()
        };
        let prompt = format!("keptrounds {mode} 5 170000 12000 1048576 36000");
        let end = within(
            "the non-quiet multi-round turn",
            world.serve_with(
                &surface,
                json!({ "role": "user", "content": prompt }),
                Some(held("sess-1")),
                Some("RULES"),
                "default",
                CancellationToken::new(),
                turns,
            ),
        )
        .await;
        let text = completed_text(&end);
        let log = world.log();
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "mode={mode}: must not compact below 256,000 trigger: {log:?}");
        assert_eq!(world.logged("session/cancel"), 0, "mode={mode}: must not send session/cancel below trigger: {log:?}");
        assert!(log.iter().any(|line| line == "keptrounds-bg-completed"), "mode={mode}: background call completed: {log:?}");
        assert!(log.iter().any(|line| line == "keptrounds-after-ok"), "mode={mode}: post-background tool ran normally: {log:?}");
        assert!(text.contains("keptrounds-done"), "mode={mode}: turn completed cleanly without rollover: {text}");
    }
}

/// Defect caught: while an agent-owned call opened in the current step is still open, launching a second Mixdog tool
/// after a first Mixdog answer must not seal the first answer into the current step (where a delayed `usage_update`
/// would discard it) and a second `usage_update` must not clear `appended`; both answers remain counted so compaction
/// triggers once the own call completes and the turn becomes quiet.
#[tokio::test]
async fn open_own_call_across_mixdog_answers_does_not_undercount_on_delayed_usage() {
    let (world, tools) = handing_in(World::official(&[]));
    tools.release.add_permits(2);
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("OPEN_OWN_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };
    let end = within("open own call across mixdog answers", world.ask(&surface, "openownundercount 240000 1048576 36000 18000", turns)).await;
    let text = completed_text(&end);
    let log = world.log();
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "must compact once own call closes with full appended counted: {log:?}");
    assert!(text.contains("resumed=false") && text.contains("OPEN_OWN_SUMMARY"), "fresh session continued turn: {text}");
    assert!(log.iter().any(|line| line == "openown-m1-ok"), "M1 ran while a1 was open: {log:?}");
    assert!(log.iter().any(|line| line == "openown-m2-ok"), "M2 ran while a1 was open: {log:?}");
    assert!(log.iter().any(|line| line == "openown-after-refused"), "follow-up tool refused on rollover: {log:?}");
    let done_idx = log.iter().position(|line| line == "openown-a1-completed").unwrap_or_else(|| panic!("a1 must complete: {log:?}"));
    let cancel_idx = log.iter().position(|line| line == "session/cancel").unwrap_or_else(|| panic!("missing session/cancel: {log:?}"));
    assert!(done_idx < cancel_idx, "session/cancel ({cancel_idx}) must wait for open own call a1 ({done_idx}): {log:?}");
}

/// The segment a rollover cancels reports its usage, as every other end of a segment does.
#[tokio::test]
async fn mid_turn_compaction_reports_cancelled_segment_usage() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let turns = Turns { summary: Some(Ok("USAGE_SUMMARY")), calls: Some(tools.calls(&surface)), auto_compact: true, ..Turns::default() };

    let end = world.ask(&surface, "midcompact 260687 1048576 read shell", turns).await;
    completed_text(&end);
    let usages: Vec<TurnUsage> = surface
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Usage(u) => Some(u),
            _ => None,
        })
        .collect();
    assert_eq!(usages.len(), 2, "one usage report per segment: {usages:?}");
    assert_eq!(usages[0].context.map(|context| context.used), Some(260_687), "the cancelled segment reports its context: {usages:?}");
    assert_eq!(usages[0].tool_calls, 1, "the cancelled segment reports its tool call: {usages:?}");
}

/// On mid-turn rollover, the fresh session still receives the turn's image and file attachments (both when the agent
/// supports embedded resources and when text files are sent as inline text blocks).
#[tokio::test]
async fn mid_turn_compaction_resends_turn_image_and_file_attachments_to_fresh_session() {
    let input = || {
        json!({
            "role": "user",
            "content": [
                { "type": "image", "mimeType": "image/png", "attachmentRef": "stored" },
                { "type": "text", "attachmentRef": "note", "filename": "note.md" },
                { "type": "file", "mimeType": "application/pdf", "attachmentRef": "paper", "filename": "paper.pdf" },
                { "type": "text", "text": "midcompact 260687 1048576 read shell" },
            ]
        })
    };

    // 1. Agent with embeddedContext enabled: image block + embedded `resource` (note) + `resource_link` (paper).
    let (embedded_world, embedded_tools) = handing_in(World::official(&[("FAKE_AGENT_EMBEDDED", "1")]));
    let embedded_surface = Surface::default();
    let embedded_turns =
        Turns { summary: Some(Ok("ATTACH_EMBEDDED_SUMMARY")), calls: Some(embedded_tools.calls(&embedded_surface)), auto_compact: true, ..Turns::default() };
    let embedded_end = within(
        "embedded mid-turn rollover with attachments",
        embedded_world.serve_with(&embedded_surface, input(), None, Some("RULES"), "default", CancellationToken::new(), embedded_turns),
    )
    .await;
    assert!(matches!(embedded_end, TurnEnd::Completed { .. }), "the embedded turn did not complete: {embedded_end:?} {:?}", embedded_world.log());
    let embedded_text = completed_text(&embedded_end);
    assert!(embedded_text.contains("resumed=false"), "fresh session answered: {embedded_text}");
    assert_eq!(embedded_world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", embedded_world.log());
    assert!(embedded_text.contains("images=1"), "fresh session must receive turn image block: {embedded_text}");
    let (_, embedded_files_raw) = embedded_text.rsplit_once(" files=").expect("files suffix");
    let embedded_files: Value = serde_json::from_str(embedded_files_raw).expect("files json");
    let expected_note = json!({
        "type": "resource",
        "resource": { "uri": "file:///C:/data%20dir/blobs/note", "mimeType": "text/plain", "text": "# Notes\nplover" }
    });
    let expected_paper = json!({
        "type": "resource_link",
        "uri": "file:///C:/data%20dir/blobs/paper",
        "name": "paper.pdf",
        "mimeType": "application/pdf"
    });
    assert_eq!(embedded_files, json!([expected_note, expected_paper]), "fresh session must receive embedded + linked file blocks");

    // 2. Agent without embeddedContext: image block + `[Attached file: note.md]` text block + `resource_link` (paper).
    let (plain_world, plain_tools) = handing_in(World::official(&[]));
    let plain_surface = Surface::default();
    let plain_turns =
        Turns { summary: Some(Ok("ATTACH_PLAIN_SUMMARY")), calls: Some(plain_tools.calls(&plain_surface)), auto_compact: true, ..Turns::default() };
    let plain_end = within(
        "plain mid-turn rollover with attachments",
        plain_world.serve_with(&plain_surface, input(), None, Some("RULES"), "default", CancellationToken::new(), plain_turns),
    )
    .await;
    let plain_text = completed_text(&plain_end);
    assert!(plain_text.contains("resumed=false"), "fresh session answered: {plain_text}");
    assert_eq!(plain_world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", plain_world.log());
    assert!(plain_text.contains("images=1"), "fresh session must receive turn image block: {plain_text}");
    assert!(plain_text.contains("[Attached file: note.md]\n# Notes\nplover"), "fresh session must receive inline text attachment: {plain_text}");
    let (_, plain_files_raw) = plain_text.rsplit_once(" files=").expect("files suffix");
    let plain_files: Value = serde_json::from_str(plain_files_raw).expect("files json");
    assert_eq!(plain_files, json!([expected_paper]), "fresh session must receive resource_link file block");
}

/// Review 2 P1: a `tool_call` with status `pending`, omitted status (ACP default `pending`), or `in_progress` counts
/// as open; when `session/request_permission` arrives after crossing the compaction trigger, Mixdog answers it
/// normally (never deferring or freezing), lets the call finish with its real result, and rolls over at the quiet
/// point after it completes.
#[tokio::test]
async fn mid_turn_compaction_does_not_freeze_on_pending_or_permission_held_agent_call() {
    for mode in ["pending", "nostatus", "inprogress", "after_nostatus"] {
        let world = World::official(&[]);
        let surface = Surface::default();
        surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns { summary: Some(Ok("P1_SUMMARY")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };

        let end = world.ask(&surface, &format!("pendingpermcompact {mode} 260687 1048576"), turns).await;
        let text = completed_text(&end);
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mode={mode}: mid-turn compaction fires once after p1 completes");
        assert!(text.contains("resumed=false"), "mode={mode}: fresh session continued: {text}");
        assert_eq!(world.logged("start acp"), 2, "mode={mode}: rollover retires old !closes server: {:?}", world.log());
        assert!(text.contains("P1_SUMMARY"), "mode={mode}: fresh session received summary: {text}");

        let log = world.log();
        let done_idx =
            log.iter().position(|line| line == "pending-perm-p1-completed").unwrap_or_else(|| panic!("mode={mode}: p1 must complete before cancel: {log:?}"));
        let cancel_idx = log.iter().position(|line| line == "session/cancel").unwrap_or_else(|| panic!("mode={mode}: missing session/cancel: {log:?}"));
        assert!(done_idx < cancel_idx, "mode={mode}: session/cancel ({cancel_idx}) must follow p1 completion ({done_idx}): {log:?}");

        let tool_rows: Vec<Value> = surface
            .events()
            .into_iter()
            .filter_map(|e| match e {
                Event::Commit(item) if item.body.get("role").and_then(Value::as_str) == Some("tool") => Some(item.body),
                _ => None,
            })
            .collect();
        assert_eq!(tool_rows.len(), 1, "mode={mode}: p1 committed once: {tool_rows:?}");
        assert_eq!(tool_rows[0].get("toolKind").and_then(Value::as_str), Some("normal"), "mode={mode}: p1 keeps its real normal result: {:?}", tool_rows[0]);
        assert!(tool_rows[0].to_string().contains("P1_APPROVED_RESULT"), "mode={mode}: p1 keeps its real output: {:?}", tool_rows[0]);
    }
}

/// If a permission request was approved before `usage_update` crossed the trigger, the agent may execute the tool
/// without emitting an intermediate `in_progress` update: Mixdog waits for its completion so its real result commits
/// before rolling over.
#[tokio::test]
async fn mid_turn_compaction_waits_for_approved_permission_call_without_in_progress_update() {
    let world = World::official(&[]);
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns { summary: Some(Ok("APPROVED_PERM_SUMMARY")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };

    let end = world.ask(&surface, "approvedpermcompact 260687 1048576", turns).await;
    let text = completed_text(&end);
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction fires once after approved call completes");
    assert!(text.contains("resumed=false"), "fresh session continued: {text}");
    assert_eq!(world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", world.log());
    assert!(text.contains("APPROVED_PERM_SUMMARY"), "fresh session received summary: {text}");

    let tool_rows: Vec<Value> = surface
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Commit(item) if item.body.get("role").and_then(Value::as_str) == Some("tool") => Some(item.body),
            _ => None,
        })
        .collect();
    assert!(
        tool_rows.iter().any(|row| row.to_string().contains("APPROVED_CMD_OUTPUT") && row.get("toolKind").and_then(Value::as_str) == Some("normal")),
        "approved call must keep its real completed result: {tool_rows:?}"
    );
}

/// A `pending` agent call opened before `usage_update` that transitions to `in_progress` without requesting permission
/// is waited on until completion so its real result commits before rollover.
#[tokio::test]
async fn mid_turn_compaction_waits_when_pending_call_starts_in_progress_after_usage_update() {
    let world = World::official(&[]);
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns { summary: Some(Ok("PENDING_STARTED_SUMMARY")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };

    let end = world.ask(&surface, "pendingstartscompact 260687 1048576", turns).await;
    let text = completed_text(&end);
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction fires once after call finishes");
    assert!(text.contains("resumed=false"), "fresh session continued: {text}");
    assert_eq!(world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", world.log());
    assert!(text.contains("PENDING_STARTED_SUMMARY"), "fresh session received summary: {text}");

    let tool_rows: Vec<Value> = surface
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Commit(item) if item.body.get("role").and_then(Value::as_str) == Some("tool") => Some(item.body),
            _ => None,
        })
        .collect();
    assert!(
        tool_rows.iter().any(|row| row.to_string().contains("AUTO_STARTED_OUTPUT") && row.get("toolKind").and_then(Value::as_str) == Some("normal")),
        "auto-started call must keep its real result: {tool_rows:?}"
    );
}

/// Review 3 P1 #1: an auto-allowed call `a1` that stays `pending` (no `in_progress` update) alongside sibling `b1`
/// must not be killed or recorded as unstarted when `b1` completes after `usage_update` crosses the trigger; rollover
/// waits until `a1` completes too and keeps both real results.
#[tokio::test]
async fn mid_turn_compaction_waits_for_pending_call_without_in_progress_when_sibling_completes() {
    let world = World::official(&[]);
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns { summary: Some(Ok("PENDING_PARALLEL_SUMMARY")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };

    let end = world.ask(&surface, "pendingparallelcompact 260687 1048576", turns).await;
    let text = completed_text(&end);
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction fires once after both a1 and b1 complete");
    assert!(text.contains("resumed=false") && text.contains("PENDING_PARALLEL_SUMMARY"), "fresh session continued: {text}");
    assert_eq!(world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", world.log());

    let log = world.log();
    let done_idx = log.iter().position(|line| line == "pending-parallel-a1-completed").expect("a1 completed logged");
    let cancel_idx = log.iter().position(|line| line == "session/cancel").expect("session/cancel logged");
    assert!(done_idx < cancel_idx, "session/cancel ({cancel_idx}) must wait for pending a1 ({done_idx}): {log:?}");

    let tool_rows: Vec<Value> = surface
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Commit(item) if item.body.get("role").and_then(Value::as_str) == Some("tool") => Some(item.body),
            _ => None,
        })
        .collect();
    assert!(
        tool_rows.iter().any(|row| row.to_string().contains("B1_REAL_RESULT") && row.get("toolKind").and_then(Value::as_str) == Some("normal")),
        "b1 keeps its real result: {tool_rows:?}"
    );
    assert!(
        tool_rows.iter().any(|row| row.to_string().contains("A1_PENDING_REAL_RESULT") && row.get("toolKind").and_then(Value::as_str) == Some("normal")),
        "pending a1 keeps its real result: {tool_rows:?}"
    );
}

/// Review 3 P1 #2: when an in-flight parent call `a1` issues a child `session/request_permission` and a Mixdog MCP
/// `tools/call` after `usage_update` crosses the trigger, neither is deferred or refused so `a1` cannot freeze; all
/// calls keep their real results and rollover happens once `a1` completes.
#[tokio::test]
async fn mid_turn_compaction_does_not_freeze_when_in_flight_call_issues_child_permission_and_mixdog_tool() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("SUBAGENT_CHILD_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };

    let end = world.ask(&surface, "subagentchildcompact 260687 1048576", turns).await;
    let text = completed_text(&end);
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction fires once after parent a1 completes");
    assert!(text.contains("resumed=false") && text.contains("SUBAGENT_CHILD_SUMMARY"), "fresh session continued: {text}");
    assert_eq!(world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", world.log());

    let log = world.log();
    assert!(log.iter().any(|line| line == "subagent-read-ok"), "Mixdog child tool must be answered normally while a1 is open: {log:?}");
    let done_idx = log.iter().position(|line| line == "parent-a1-completed").expect("parent a1 completed logged");
    let cancel_idx = log.iter().position(|line| line == "session/cancel").expect("session/cancel logged");
    assert!(done_idx < cancel_idx, "session/cancel ({cancel_idx}) must wait for parent a1 ({done_idx}): {log:?}");

    let tool_rows: Vec<Value> = surface
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Commit(item) if item.body.get("role").and_then(Value::as_str) == Some("tool") => Some(item.body),
            _ => None,
        })
        .collect();
    assert!(
        tool_rows.iter().any(|row| row.to_string().contains("CHILD1_REAL_RESULT") && row.get("toolKind").and_then(Value::as_str) == Some("normal")),
        "child permission call keeps its real result: {tool_rows:?}"
    );
    assert!(
        tool_rows.iter().any(|row| row.to_string().contains("PARENT_A1_REAL_RESULT") && row.get("toolKind").and_then(Value::as_str) == Some("normal")),
        "parent a1 keeps its real result: {tool_rows:?}"
    );
    let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
    assert_eq!(ran_tools, vec!["read".to_owned()], "Mixdog child tool ran normally while a1 was open");
}

/// Review 3 P1 #3: forwarded text, thought, plan, child call completion, and multiple `usage_update`s never demote an
/// open call `a1`; rollover waits until `a1` completes and preserves every call's real result.
#[tokio::test]
async fn mid_turn_compaction_waits_for_open_call_across_text_thought_plan_child_calls_and_multiple_usage_updates() {
    let world = World::official(&[]);
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns { summary: Some(Ok("SUBAGENT_ACTIVITY_SUMMARY")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };

    let end = world.ask(&surface, "subagentactivitycompact 260687 1048576", turns).await;
    let text = completed_text(&end);
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction fires once after a1 completes");
    assert!(text.contains("resumed=false") && text.contains("SUBAGENT_ACTIVITY_SUMMARY"), "fresh session continued: {text}");
    assert_eq!(world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", world.log());

    let log = world.log();
    let done_idx = log.iter().position(|line| line == "subagent-activity-a1-completed").expect("a1 completed logged");
    let cancel_idx = log.iter().position(|line| line == "session/cancel").expect("session/cancel logged");
    assert!(done_idx < cancel_idx, "session/cancel ({cancel_idx}) must wait for a1 ({done_idx}): {log:?}");

    let tool_rows: Vec<Value> = surface
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Commit(item) if item.body.get("role").and_then(Value::as_str) == Some("tool") => Some(item.body),
            _ => None,
        })
        .collect();
    assert!(
        tool_rows.iter().any(|row| row.to_string().contains("C1_REAL_RESULT") && row.get("toolKind").and_then(Value::as_str) == Some("normal")),
        "child call c1 keeps its real result: {tool_rows:?}"
    );
    assert!(
        tool_rows.iter().any(|row| row.to_string().contains("A1_AFTER_ACTIVITY_RESULT") && row.get("toolKind").and_then(Value::as_str) == Some("normal")),
        "open call a1 keeps its real result: {tool_rows:?}"
    );
}

/// Review 2 P2 / no quiet point before turn end: when an open call `bg1` remains open until `end_turn`, no mid-turn
/// rollover occurs, nothing is killed or falsely recorded as error/interrupted, `bg1` is handed off as a normal
/// background call, and the next turn compacts pre-turn.
#[tokio::test]
async fn mid_turn_compaction_skips_rollover_when_open_call_never_reaches_quiet_point_before_turn_end() {
    let world = World::official(&[]);
    let surface1 = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns1 =
        Turns { summary: Some(Ok("SHOULD_NOT_ROLL_OVER_MID_TURN")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };

    let end1 = world.ask(&surface1, "bgneverquietcompact 260687 1048576", turns1).await;
    assert!(matches!(end1, TurnEnd::Completed { .. }), "turn must complete normally without mid-turn rollover: {end1:?}");
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "no mid-turn rollover without a quiet point");

    let tool_rows: Vec<Value> = surface1
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Commit(item) if item.body.get("role").and_then(Value::as_str) == Some("tool") => Some(item.body),
            _ => None,
        })
        .collect();
    assert!(
        tool_rows.iter().any(|row| row.to_string().contains("C1_REAL_RESULT") && row.get("toolKind").and_then(Value::as_str) == Some("normal")),
        "completed call c1 keeps its real result: {tool_rows:?}"
    );
    assert!(
        tool_rows
            .iter()
            .any(|row| row.to_string().contains("Still running in the agent's background.") && row.get("toolKind").and_then(Value::as_str) == Some("normal")),
        "open call bg1 handed off normally as background, never error: {tool_rows:?}"
    );

    // Next turn compacts pre-turn onto a fresh session.
    let surface2 = Surface::default();
    let turns2 = Turns {
        summary: Some(Ok("NEXT_TURN_PRE_COMPACT_SUMMARY")),
        auto_compact: true,
        last_context_tokens: Some(260_687),
        context_window: Some(1_048_576),
        ..Turns::default()
    };
    let end2 = within(
        "pre-turn compaction after non-quiet turn",
        world.serve_with(
            &surface2,
            json!({ "role": "user", "content": "whoami" }),
            Some(held("sess-1")),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns2,
        ),
    )
    .await;
    let text2 = completed_text(&end2);
    assert!(text2.contains("resumed=false") && text2.contains("NEXT_TURN_PRE_COMPACT_SUMMARY"), "next turn compacted pre-turn: {text2}");
    assert_eq!(world.logged("start acp"), 2, "pre-turn compaction retires old !closes server: {:?}", world.log());
}

/// When a Mixdog tool and an agent-owned tool are both in flight as `usage_update` crosses the trigger, `slow`
/// finishing first while `a1` is still open delivers its real answer normally (nothing deferred/refused), and rollover
/// occurs at the quiet point once `a1` completes too with both real results committed.
#[tokio::test]
async fn mid_turn_compaction_waits_for_parallel_mixdog_and_agent_calls_to_both_commit() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("PARALLEL_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };

    // `slow` ends once the turn has read the report the agent makes while `slow` and `a1` run; `a1` ends after `slow`'s answer.
    let release = async {
        surface.until_context(260_687).await;
        tools.release.add_permits(1);
    };
    let (end, ()) = tokio::join!(world.ask(&surface, "parallelcompact 260687 1048576 slow", turns), release);

    let text = completed_text(&end);
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction fires once after both parallel calls finish");
    assert!(text.contains("resumed=false") && text.contains("PARALLEL_SUMMARY"), "fresh session continued: {text}");
    assert_eq!(world.logged("start acp"), 2, "rollover retires old !closes server: {:?}", world.log());

    let log = world.log();
    assert!(log.iter().any(|line| line == "parallel-slow-answered"), "slow answer must be delivered while a1 is still open: {log:?}");
    let done_idx = log.iter().position(|line| line == "parallel-a1-completed").expect("a1 completed logged");
    let cancel_idx = log.iter().position(|line| line == "session/cancel").expect("session/cancel logged");
    assert!(done_idx < cancel_idx, "session/cancel ({cancel_idx}) must wait for a1 ({done_idx}): {log:?}");

    let tool_rows: Vec<Value> = surface
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Commit(item) if item.body.get("role").and_then(Value::as_str) == Some("tool") => Some(item.body),
            _ => None,
        })
        .collect();
    assert_eq!(tool_rows.len(), 2, "both slow and a1 committed their tool result rows: {tool_rows:?}");
    assert!(
        tool_rows.iter().any(|row| row.to_string().contains("PARALLEL_A1_RESULT") && row.get("toolKind").and_then(Value::as_str) == Some("normal")),
        "parallel agent call keeps its real result: {tool_rows:?}"
    );
}

/// Cancelling a turn while waiting for a quiet point closes the open call as cancelled error, settles progress, and
/// returns `TurnEnd::Interrupted` without rolling over.
#[tokio::test]
async fn cancel_during_mid_turn_compaction_drain_stops_cleanly() {
    let world = World::official(&[]);
    let surface = Surface::default();
    let cancel = CancellationToken::new();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let (progress, watched) = tokio::sync::watch::channel(mixdog_core_run::run_host::progress::RunProgress::default());
    let turns = Turns {
        summary: Some(Ok("SHOULD_NOT_COMPACT")),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        progress: Some(progress),
        ..Turns::default()
    };

    let cancel_trigger = cancel.clone();
    // The user stops the turn once it has read the report the agent makes while `a1` is open.
    let stop = async {
        surface.until_context(260_687).await;
        cancel_trigger.cancel();
    };
    let serving = within(
        "cancel while waiting for quiet point",
        world.serve_with(&surface, json!({ "role": "user", "content": "canceldraincompact 260687 1048576" }), None, Some("RULES"), "default", cancel, turns),
    );
    let (end, ()) = tokio::join!(serving, stop);

    assert!(matches!(end, TurnEnd::Interrupted), "expected TurnEnd::Interrupted, got {end:?}");
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "user cancel must not trigger mid-turn rollover");
    assert_eq!(watched.borrow().stage().as_deref(), Some("done"), "progress must settle to done on cancel");

    let tool_rows: Vec<Value> = surface
        .events()
        .into_iter()
        .filter_map(|e| match e {
            Event::Commit(item) if item.body.get("role").and_then(Value::as_str) == Some("tool") => Some(item.body),
            _ => None,
        })
        .collect();
    assert!(
        tool_rows.iter().any(|row| row.to_string().contains("Cancelled") && row.get("toolKind").and_then(Value::as_str) == Some("error")),
        "open call closed as cancelled error: {tool_rows:?}"
    );
}

#[tokio::test]
async fn acp_image_generate_and_edit_isolate_tools_stage_references_and_retire_shared_server() {
    let world = World::official(&[]);
    let image_gen = mixdog_acp::image::AgentImageGen::new(world.agents.clone());

    assert!(image_gen.authenticated("acp-antigravity").await, "installed & signed-in official server reports authenticated");
    assert_eq!(image_gen.unavailable_reason("acp-antigravity").await, None);
    // authenticated() and unavailable_reason() must read local state only, never starting a readiness check or spawning a process.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(world.log().is_empty(), "authenticated/unavailable_reason must not start a readiness check: {:?}", world.log());
    let rows = image_gen.catalog_models("acp-antigravity").await.expect("catalog models");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["id"], mixdog_acp::image::IMAGE_MODEL_ID);

    // 1. Plain image generation.
    let generated = within(
        "acp image generate",
        image_gen.generate(
            mixdog_acp::image::AcpImageRequest {
                provider: "acp-antigravity".into(),
                prompt: "a sunset over mountains".into(),
                aspect_ratio: Some("16:9".into()),
                references: Vec::new(),
            },
            &CancellationToken::new(),
        ),
    )
    .await
    .expect("generate succeeds");
    assert_eq!(generated.mime, "image/jpeg");
    assert!(!generated.bytes.is_empty());
    assert_eq!(generated.revised_prompt.as_deref(), Some("refined sunset over mountains"));
    assert_eq!(generated.usage, Some(json!({ "inputTokens": 120, "cachedTokens": 40, "outputTokens": 35, "images": 1 })));
    // Generated image file and session brain folder in agent home must be removed after bytes are extracted.
    let agent_folder = home_of(world.dir.path(), "antigravity").join("antigravity-acp");
    #[allow(clippy::disallowed_methods, reason = "test checks brain cleanup")]
    let remaining_brain: usize = std::fs::read_dir(agent_folder.join("brain")).map(|d| d.count()).unwrap_or(0);
    assert_eq!(remaining_brain, 0, "generated image brain folder must be removed on success");
    assert!(exists(&agent_folder.join("settings.json")) && exists(&agent_folder.join("acp_token.json")), "sign-in files must stay intact");

    // Wait briefly for SharedServer retirement on stdin EOF after the non-closing image session ends.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while tokio::time::Instant::now() < deadline && !world.log().iter().any(|l| l == "eof") {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let log = world.log();
    let session_line = log.iter().find(|l| l.starts_with("image-session ")).expect("image-session logged");
    assert!(!session_line.contains("generate_image"), "generate_image must be enabled in image-only session: {session_line}");
    assert!(session_line.contains("search_web") && session_line.contains("run_command"), "other tools stay disabled: {session_line}");
    assert!(session_line.contains("mcp=0") && session_line.contains("fs_read=false"), "no MCP or fs.readTextFile: {session_line}");
    assert!(log.iter().any(|l| l == "eof"), "image-only session must retire shared server to avoid helper pileup: {log:?}");

    // 2. Edit with a staged reference image.
    let edited = within(
        "acp image edit",
        image_gen.generate(
            mixdog_acp::image::AcpImageRequest {
                provider: "acp-antigravity".into(),
                prompt: "add dramatic storm clouds".into(),
                aspect_ratio: Some("16:9".into()),
                references: vec![mixdog_acp::image::AcpImageReference {
                    bytes: b"\x89PNG\r\n\x1a\n12345678".to_vec(),
                    mime: "image/png".into(),
                    name: "source.png".into(),
                }],
            },
            &CancellationToken::new(),
        ),
    )
    .await
    .expect("edit succeeds");
    assert_eq!(edited.mime, "image/jpeg");
    assert!(!edited.bytes.is_empty());

    let log_after_edit = world.log();
    assert!(log_after_edit.iter().any(|l| l == "image-ref-bytes=16"), "fake agent read exact staged reference bytes: {log_after_edit:?}");
    // Sandbox folder must be cleaned up after completion.
    let sandbox_root = world.dir.path().join("acp-agents").join("image-sandbox");
    #[allow(clippy::disallowed_methods, reason = "test checks sandbox cleanup")]
    let remaining: usize = std::fs::read_dir(&sandbox_root).map(|d| d.count()).unwrap_or(0);
    assert_eq!(remaining, 0, "image sandbox directories must be cleaned up");

    // 3. Ordinary Antigravity chat session still keeps generate_image disabled.
    let surface = Surface::default();
    let end = world.ask(&surface, "meta", Turns::default()).await;
    let text = completed_text(&end);
    assert!(text.contains("generate_image"), "ordinary Antigravity session must keep generate_image disabled: {text}");
}

#[tokio::test]
async fn acp_image_refuses_disallowed_tools_and_out_of_sandbox_image_paths() {
    let world = World::official(&[]);
    let image_gen = mixdog_acp::image::AgentImageGen::new(world.agents.clone());

    let bad_path = within(
        "acp image bad path",
        image_gen.generate(
            mixdog_acp::image::AcpImageRequest {
                provider: "acp-antigravity".into(),
                prompt: "FAKE_IMG_BAD_PATH".into(),
                aspect_ratio: None,
                references: Vec::new(),
            },
            &CancellationToken::new(),
        ),
    )
    .await
    .expect_err("out-of-sandbox ImagePaths must be refused");
    assert_eq!(bad_path.kind, mixdog_acp::image::AcpImageErrorKind::Refusal);

    let other_tool = within(
        "acp image other tool",
        image_gen.generate(
            mixdog_acp::image::AcpImageRequest {
                provider: "acp-antigravity".into(),
                prompt: "FAKE_IMG_OTHER_TOOL".into(),
                aspect_ratio: None,
                references: Vec::new(),
            },
            &CancellationToken::new(),
        ),
    )
    .await
    .expect_err("non-generate_image tool must be refused");
    assert_eq!(other_tool.kind, mixdog_acp::image::AcpImageErrorKind::Refusal);

    let denied_count = world.log().iter().filter(|l| l.as_str() == "image-perm=denied").count();
    assert_eq!(denied_count, 2, "both disallowed calls must be denied at permission gate");
}

#[tokio::test]
async fn acp_image_surfaces_tool_failure_policy_refusal_and_auth_error_in_plain_words() {
    let world = World::official(&[]);
    let image_gen = mixdog_acp::image::AgentImageGen::new(world.agents.clone());

    let tool_fail = within(
        "acp image tool fail",
        image_gen.generate(
            mixdog_acp::image::AcpImageRequest {
                provider: "acp-antigravity".into(),
                prompt: "FAKE_IMG_TOOL_FAIL".into(),
                aspect_ratio: None,
                references: Vec::new(),
            },
            &CancellationToken::new(),
        ),
    )
    .await
    .expect_err("tool failure must return error");
    assert_eq!(tool_fail.kind, mixdog_acp::image::AcpImageErrorKind::Failed);
    assert!(tool_fail.message.contains("Could not read input image."), "unexpected tool failure message: {}", tool_fail.message);
    let brain_root = home_of(world.dir.path(), "antigravity").join("antigravity-acp").join("brain");
    #[allow(clippy::disallowed_methods, reason = "test checks brain cleanup on failure")]
    let remaining_after_fail: usize = std::fs::read_dir(&brain_root).map(|d| d.count()).unwrap_or(0);
    assert_eq!(remaining_after_fail, 0, "brain folder must be cleaned up on tool failure");

    let refused = within(
        "acp image policy refusal",
        image_gen.generate(
            mixdog_acp::image::AcpImageRequest {
                provider: "acp-antigravity".into(),
                prompt: "FAKE_IMG_POLICY_REFUSE".into(),
                aspect_ratio: None,
                references: Vec::new(),
            },
            &CancellationToken::new(),
        ),
    )
    .await
    .expect_err("policy refusal must return error");
    assert_eq!(refused.kind, mixdog_acp::image::AcpImageErrorKind::Refusal);
    assert!(refused.message.contains("violates content policy"), "unexpected refusal message: {}", refused.message);

    let auth_err = within(
        "acp image auth fail",
        image_gen.generate(
            mixdog_acp::image::AcpImageRequest {
                provider: "acp-antigravity".into(),
                prompt: "FAKE_IMG_AUTH_FAIL".into(),
                aspect_ratio: None,
                references: Vec::new(),
            },
            &CancellationToken::new(),
        ),
    )
    .await
    .expect_err("auth error must return sign-in error");
    assert_eq!(auth_err.kind, mixdog_acp::image::AcpImageErrorKind::SignIn);
    assert!(auth_err.message.contains("signed out"), "unexpected auth error message: {}", auth_err.message);
    assert!(!image_gen.authenticated("acp-antigravity").await, "auth error marks agent signed out");
}

#[tokio::test]
async fn acp_image_reads_file_only_output_from_agent_home() {
    let world = World::official(&[]);
    let image_gen = mixdog_acp::image::AgentImageGen::new(world.agents.clone());

    let reply = within(
        "acp image file-only output",
        image_gen.generate(
            mixdog_acp::image::AcpImageRequest {
                provider: "acp-antigravity".into(),
                prompt: "FAKE_IMG_FILE_ONLY".into(),
                aspect_ratio: None,
                references: Vec::new(),
            },
            &CancellationToken::new(),
        ),
    )
    .await
    .expect("file-only output from agent home succeeds");
    assert_eq!(reply.mime, "image/png");
    assert_eq!(reply.bytes, b"\x89PNG\r\n\x1a\nfile-only-bytes");
    let file_only_path = home_of(world.dir.path(), "antigravity").join("brain").join("fake-file-only").join("saved.png");
    assert!(!file_only_path.exists(), "file-only generated image must be deleted after its bytes are read");

    // Cancel after server wrote an in-flight image file in the session brain dir: must clean up the brain dir too.
    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    let log_dir = world.dir.path().to_path_buf();
    let cancel_task = tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while tokio::time::Instant::now() < deadline {
            #[allow(clippy::disallowed_methods, reason = "test polls fake agent log")]
            let text = std::fs::read_to_string(log_dir.join("agent.log")).unwrap_or_default();
            if text.lines().any(|line| line == "image-cancel-wrote") {
                cancel_trigger.cancel();
                return;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    });
    let cancelled = within(
        "acp image cancel after write",
        image_gen.generate(
            mixdog_acp::image::AcpImageRequest {
                provider: "acp-antigravity".into(),
                prompt: "FAKE_IMG_CANCEL_AFTER_WRITE".into(),
                aspect_ratio: None,
                references: Vec::new(),
            },
            &cancel,
        ),
    )
    .await
    .expect_err("cancelled request returns Cancelled");
    let _ = cancel_task.await;
    assert_eq!(cancelled.kind, mixdog_acp::image::AcpImageErrorKind::Cancelled);
    let brain_root = home_of(world.dir.path(), "antigravity").join("antigravity-acp").join("brain");
    #[allow(clippy::disallowed_methods, reason = "test checks brain cleanup on cancel")]
    let remaining_after_cancel: usize = std::fs::read_dir(&brain_root).map(|d| d.count()).unwrap_or(0);
    assert_eq!(remaining_after_cancel, 0, "brain folder must be cleaned up on cancellation");
}

#[tokio::test]
async fn acp_image_reports_unavailable_causes_without_starting_readiness_check() {
    let world = World::official(&[]);
    let image_gen = mixdog_acp::image::AgentImageGen::new(world.agents.clone());

    // 1. ACP agents turned off.
    world.enabled.store(false, Ordering::SeqCst);
    assert!(!image_gen.authenticated("acp-antigravity").await);
    assert_eq!(image_gen.unavailable_reason("acp-antigravity").await.as_deref(), Some("ACP agents are turned off in Settings."));
    world.enabled.store(true, Ordering::SeqCst);

    // 2. Installed build too old: its build folder holds the helpers, as an install of it leaves them.
    let builds = world.dir.path().join("acp-agents").join("bin").join("antigravity");
    let installed_json = builds.join("installed.json");
    #[allow(clippy::disallowed_methods, reason = "test rewrites installed.json")]
    let orig_installed = std::fs::read_to_string(&installed_json).expect("installed.json");
    let mut parsed: Value = serde_json::from_str(&orig_installed).expect("valid json");
    parsed["version"] = json!("1.0.0");
    let Distribution::Registry { helpers, .. } = &world.preset.distribution else { panic!("the official server is a registry agent") };
    #[allow(clippy::disallowed_methods, reason = "test installs an old build")]
    {
        std::fs::create_dir_all(builds.join("1.0.0")).expect("the old build");
        for helper in helpers {
            std::fs::write(builds.join("1.0.0").join(helper), "").expect("the old build's helper");
        }
        std::fs::write(&installed_json, parsed.to_string()).expect("write old version");
    }
    assert!(!image_gen.authenticated("acp-antigravity").await);
    let too_old = image_gen.unavailable_reason("acp-antigravity").await.expect("too-old reason");
    assert!(too_old.contains("too old"), "expected too-old reason, got: {too_old}");

    // 3. Not installed.
    #[allow(clippy::disallowed_methods, reason = "test removes installed.json")]
    std::fs::remove_file(&installed_json).expect("remove installed.json");
    assert!(!image_gen.authenticated("acp-antigravity").await);
    let missing = image_gen.unavailable_reason("acp-antigravity").await.expect("not-installed reason");
    assert!(missing.contains("not installed"), "expected not-installed reason, got: {missing}");

    // 4. Installed and current, but signed out: unavailable_reason is None so sign-in prompt applies.
    #[allow(clippy::disallowed_methods, reason = "test restores installed.json")]
    std::fs::write(&installed_json, orig_installed).expect("restore installed.json");
    let token_file = home_of(world.dir.path(), "antigravity").join("antigravity-acp").join("acp_token.json");
    #[allow(clippy::disallowed_methods, reason = "test removes token")]
    std::fs::remove_file(&token_file).expect("remove token");
    assert!(!image_gen.authenticated("acp-antigravity").await);
    assert_eq!(image_gen.unavailable_reason("acp-antigravity").await, None);

    // None of the above checks may spawn a server or start a readiness check.
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(world.log().is_empty(), "authenticated/unavailable_reason must never spawn a check: {:?}", world.log());
}

/// On a shared server that advertises no close (official Antigravity), a worker let go of while the lead's turn is in
/// flight leaves the lead's turn and session on the server: the lead goes on there, at work and idle, and the server exits
/// by the end of its input only once the lead leaves too.
#[tokio::test]
async fn a_worker_let_go_of_beside_the_leads_turn_leaves_the_lead_on_its_server_until_the_lead_leaves() {
    let (world, tools) = handing_in(World::official_shared(&[]));
    let (lead, worker) = (ThreadId::from("sess_lead"), ThreadId::from("sess_worker"));
    let cwd = world.cwd();

    assert!(world.answer_in(&lead, &cwd, "whoami").await.starts_with("session=sess-1"));
    assert!(world.answer_in(&worker, &cwd, "whoami").await.starts_with("session=sess-2"));
    let server = world.agents.running(&lead).expect("lead session").connection.clone();

    let surface = Surface::default();
    let lead_turn = world.prompt_with(&lead, &surface, r#"tool slow {}"#, Some("sess-1"), CancellationToken::new(), Some(tools.calls(&surface)));
    let release_during_turn = async {
        surface.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        world.agents.release(&worker);
        tools.release.add_permits(1);
    };
    let (end, ()) = within("lead turn finishes while worker released", async { tokio::join!(lead_turn, release_during_turn) }).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");

    let again = within("the lead's next turn", world.prompt_in(&lead, &cwd, &Surface::default(), "whoami", Some("sess-1"), CancellationToken::new())).await;
    assert!(completed_text(&again).starts_with("session=sess-1 "), "{again:?}");
    assert_eq!(world.agents.running(&lead).expect("the lead").connection.handle(), server.handle(), "the lead is neither ended nor moved");
    assert!(!server.exited().is_cancelled());
    assert_eq!((world.logged("start acp"), world.logged("session/resume sess-1")), (1, 0), "{:?}", world.log());

    world.agents.release(&lead);
    within("the server's exit once the lead left", server.exited().cancelled()).await;
    assert_eq!(world.exit_of(server.handle()), Some(CLOSED));
}

/// A search-only session on a shared server that advertises no close leaves what the server keeps for it until the server
/// exits: the idle lead's session stays on that server and goes on there, and the server exits once the lead leaves too.
#[tokio::test]
async fn a_search_only_session_on_a_no_close_shared_server_leaves_the_idle_lead_on_it() {
    use mixdog_tools::web::AcpSearchBackend;
    use mixdog_tools::web::AcpSearchRequest;

    let world = World::official_shared(&[]);
    let lead = ThreadId::from("sess_lead");
    let cwd = world.cwd();

    assert!(world.answer_in(&lead, &cwd, "whoami").await.starts_with("session=sess-1"));
    let server = world.agents.running(&lead).expect("lead session").connection.clone();

    let search = mixdog_acp::search::AgentWebSearch::new(world.agents.clone());
    let request = AcpSearchRequest {
        provider: "acp-antigravity".into(),
        model: "default".into(),
        effort: None,
        query: "whoami".into(),
        site: None,
        locale: None,
        max_results: 5,
        context_size: "low".into(),
    };
    let reply = within("search-only session", search.search(request, &CancellationToken::new())).await.expect("search reply");
    assert!(!reply.answer.is_empty(), "{reply:?}");

    let again =
        within("the lead after the search", world.prompt_in(&lead, &cwd, &Surface::default(), "whoami", Some("sess-1"), CancellationToken::new())).await;
    assert!(completed_text(&again).starts_with("session=sess-1 "), "{again:?}");
    assert_eq!(world.agents.running(&lead).expect("the lead").connection.handle(), server.handle(), "the lead is neither ended nor moved");
    assert_eq!((world.logged("start acp"), world.logged("session/resume sess-1")), (1, 0), "{:?}", world.log());

    world.agents.release(&lead);
    within("the server's exit once the lead left", server.exited().cancelled()).await;
}

/// Changing rules on a `!closes` shared server retires the old server instead of pinning the replaced session's helper
/// process across the reopen.
#[tokio::test]
async fn rules_change_on_no_close_shared_server_retires_old_server_instead_of_pinning_replaced_session() {
    let world = World::official_shared(&[]);
    let surface1 = Surface::default();
    let end1 = within(
        "first rules turn",
        world.serve_with(
            &surface1,
            json!({ "role": "user", "content": "whoami" }),
            None,
            Some("RULES-V1"),
            "default",
            CancellationToken::new(),
            Turns::default(),
        ),
    )
    .await;
    assert!(completed_text(&end1).contains("append=RULES-V1"), "{end1:?}");
    let server1 = world.agents.running(&thread()).expect("server1 session").connection.clone();

    let surface2 = Surface::default();
    let end2 = within(
        "changed rules turn",
        world.serve_with(
            &surface2,
            json!({ "role": "user", "content": "whoami" }),
            Some(held("sess-1")),
            Some("RULES-V2"),
            "default",
            CancellationToken::new(),
            Turns::default(),
        ),
    )
    .await;
    let text2 = completed_text(&end2);
    assert!(text2.contains("resumed=false") && text2.contains("append=RULES-V2"), "{text2}");
    within("old server retired on rules change", server1.exited().cancelled()).await;
    assert_ne!(world.agents.running(&thread()).expect("server2 session").connection.handle(), server1.handle());
    assert_eq!(world.logged("start acp"), 2, "{:?}", world.log());
}

/// An agent that is not idle keeps running when its thread lets go of its process while keeping it.
#[tokio::test]
async fn an_agent_that_is_not_idle_keeps_running_when_it_is_let_go_of() {
    let world = World::official(&[]);
    // The official server replies only to a prompt: the call it keeps running past the turn is never told ended.
    within("the turn", world.prompt(&thread(), &Surface::default(), "background", None, CancellationToken::new())).await;
    let busy = world.agents.running(&thread()).expect("the session with its call running in the agent's background");
    world.agents.release_idle(&thread());
    assert!(world.agents.running(&thread()).is_some_and(|running| Arc::ptr_eq(&running, &busy)), "an agent that is not idle stays");
    assert!(!busy.gone().is_cancelled());
}

/// Reads every `<stem>.pid` (`<server_pid>:<helper_pid>`) record written by fake servers into `pid_dir`.
#[allow(clippy::disallowed_methods, reason = "test reads fake server helper PID files")]
fn recorded_server_trees(pid_dir: &std::path::Path) -> Vec<(TrackedProc, TrackedProc)> {
    let Ok(entries) = std::fs::read_dir(pid_dir) else { return Vec::new() };
    let mut trees = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("pid") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else { continue };
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Some((server, child)) = text.trim().split_once(':')
            && let (Ok(server), Ok(child)) = (server.parse::<u32>(), child.parse::<u32>())
        {
            trees.push((
                TrackedProc { pid: server, lock: pid_dir.join(format!("{stem}.server.lock")) },
                TrackedProc { pid: child, lock: pid_dir.join(format!("{stem}.helper.lock")) },
            ));
        }
    }
    trees.sort_unstable();
    trees
}

/// Counts live `(server, helper)` trees among `trees` by probing each process's OS file lock.
fn live_tree_count(trees: &[(TrackedProc, TrackedProc)]) -> usize {
    trees.iter().filter(|(server, child)| process_alive(server) || process_alive(child)).count()
}

/// Waits until both `server` and its `helper` child have released their OS file locks.
async fn wait_tree_reaped(label: &str, tree: impl std::borrow::Borrow<(TrackedProc, TrackedProc)>) {
    let (server, helper) = tree.borrow();
    within(label, async {
        while process_alive(server) || process_alive(helper) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
}

/// Official Antigravity (`PerSessionServer`) gives each live session its own server process tree (reaping server,
/// helper child, and private unpack temp dir on discard), tracking live sessions rather than sessions ever opened,
/// while closable shared agents (`ProcessScope::Shared`) keep shared hosting.
#[tokio::test]
async fn per_session_server_gives_each_live_session_its_own_reaped_process_tree_while_shared_keeps_sharing() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let (a, b, c) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"), ThreadId::from("sess_c"));
    let (in_a, in_b, in_c) = (world.folder("a"), world.folder("b"), world.folder("c"));

    // Two concurrent turns on two sessions each start their own server tree and finish without interfering.
    let (ans_a, ans_b) = within("concurrent turns", async { tokio::join!(world.answer_in(&a, &in_a, "whoami"), world.answer_in(&b, &in_b, "whoami")) }).await;
    assert!(ans_a.starts_with("session=sess-1 "), "{ans_a}");
    assert!(ans_b.starts_with("session=sess-1 "), "{ans_b}");
    let conn_a = world.agents.running(&a).expect("a's session").connection.clone();
    let conn_b = world.agents.running(&b).expect("b's session").connection.clone();
    assert_ne!(conn_a.handle(), conn_b.handle(), "each live session owns a distinct server process");

    let trees_ab = recorded_server_trees(pid_dir.path());
    assert_eq!(trees_ab.len(), 2, "two server+helper trees spawned: {trees_ab:?}");
    assert_eq!(live_tree_count(&trees_ab), 2, "both trees are alive while both sessions are live: {trees_ab:?}");
    assert_eq!(world.server_temps().into_iter().filter(|temp| exists(temp)).count(), 2);

    // Releasing A reaps A's server, helper child, and unpack temp dir while B stays alive on its own tree.
    world.agents.release(&a);
    within("A's server exits", conn_a.exited().cancelled()).await;
    assert_eq!(world.exit_of(conn_a.handle()), Some(CLOSED), "dedicated server closes via stdin EOF");
    within("A's tree reaped", async {
        while live_tree_count(&trees_ab) != 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let tree_b = trees_ab.iter().find(|(srv, child)| process_alive(srv) && process_alive(child)).expect("B's tree stays alive").clone();
    assert_eq!(world.server_temps().into_iter().filter(|temp| exists(temp)).count(), 1);
    assert!(world.answer_in(&b, &in_b, "whoami").await.starts_with("session=sess-1 "));
    assert_eq!(world.agents.running(&b).expect("b's session").connection.handle(), conn_b.handle());

    // Opening C brings live trees back to 2 (tracking live sessions, never total sessions ever opened = 3).
    assert!(world.answer_in(&c, &in_c, "whoami").await.starts_with("session=sess-1 "));
    let conn_c = world.agents.running(&c).expect("c's session").connection.clone();
    let trees_abc = recorded_server_trees(pid_dir.path());
    assert_eq!(trees_abc.len(), 3, "three trees opened across lifetime: {trees_abc:?}");
    assert_eq!(live_tree_count(&trees_abc), 2, "only two trees live (B and C): {trees_abc:?}");
    assert!(process_alive(&tree_b.0) && process_alive(&tree_b.1), "B's tree untouched by C");

    // Releasing B and C leaves zero live server/helper processes and zero temp dirs.
    world.agents.release(&b);
    world.agents.release(&c);
    within("B and C exit", async {
        conn_b.exited().cancelled().await;
        conn_c.exited().cancelled().await;
    })
    .await;
    for tree in trees_abc {
        assert!(!process_alive(&tree.0) && !process_alive(&tree.1), "tree must already be reaped when exit completes: {tree:?}");
    }
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));

    // Closable shared-scope agents keep hosting multiple live sessions on one shared server tree.
    let shared_pids = tempfile::tempdir().expect("shared pid dir");
    let shared_pids_str = shared_pids.path().to_string_lossy().into_owned();
    let shared = World::official_shared(&[("FAKE_AGENT_CHILD_PID_DIR", &shared_pids_str)]);
    assert!(shared.answer_in(&a, &shared.folder("sa"), "whoami").await.starts_with("session=sess-1 "));
    assert!(shared.answer_in(&b, &shared.folder("sb"), "whoami").await.starts_with("session=sess-2 "));
    assert_eq!(
        shared.agents.running(&a).expect("shared a").connection.handle(),
        shared.agents.running(&b).expect("shared b").connection.handle(),
        "shared preset keeps one server process tree across live sessions"
    );
    let shared_trees = recorded_server_trees(shared_pids.path());
    assert_eq!(shared_trees.len(), 1, "shared preset spawns one server tree: {shared_trees:?}");
    within("shared shutdown", shared.agents.shutdown()).await;
    assert!(!process_alive(&shared_trees[0].0) && !process_alive(&shared_trees[0].1), "shared tree must already be reaped when shutdown returns");
}

/// Mid-turn compaction on `PerSessionServer` replaces the compacting session with a new server process tree and a
/// fresh session id while reaping its old tree, and never moves an unrelated sibling session.
#[tokio::test]
async fn per_session_server_compaction_replaces_tree_with_fresh_id_without_moving_sibling() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let (world, tools) =
        handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str), ("FAKE_AGENT_UNIQUE_SESSION_ID", "1")]));
    let sibling = ThreadId::from("sess_sibling");
    let in_sibling = world.folder("sibling");

    // Sibling starts first and owns its own server tree.
    let sibling_whoami = world.answer_in(&sibling, &in_sibling, "whoami").await;
    let sibling_session = world.agents.running(&sibling).expect("sibling session");
    let sibling_id = sibling_session.session_id.clone();
    let sibling_conn = sibling_session.connection.clone();
    assert!(sibling_whoami.starts_with(&format!("session={sibling_id} ")), "{sibling_whoami}");
    let sibling_trees = recorded_server_trees(pid_dir.path());
    assert_eq!(sibling_trees.len(), 1);
    let sibling_tree = sibling_trees[0].clone();
    assert!(process_alive(&sibling_tree.0) && process_alive(&sibling_tree.1));

    // Main thread starts on its own server tree and session id before compacting.
    let before_surface = Surface::default();
    let before_turns = Turns { calls: Some(tools.calls(&before_surface)), ..Turns::default() };
    let before_end = world.ask(&before_surface, "whoami", before_turns).await;
    let before_session = world.agents.running(&thread()).expect("main session before compaction");
    let before_id = before_session.session_id.clone();
    assert!(completed_text(&before_end).starts_with(&format!("session={before_id} ")), "{before_end:?}");
    assert_ne!(before_id, sibling_id);
    let before_stored = recorded(&before_surface);
    assert_eq!(before_stored.session_id, before_id);

    // Main thread compacts mid-turn on that same session: old main tree is reaped, fresh tree + distinct fresh id completes the turn.
    let surface = Surface::default();
    let turns = Turns { summary: Some(Ok("PER_SESSION_COMPACT_SUMMARY")), calls: Some(tools.calls(&surface)), auto_compact: true, ..Turns::default() };
    let end = within(
        "mid-turn compaction",
        world.serve_with(
            &surface,
            json!({ "role": "user", "content": "midcompact 260687 1048576 read shell" }),
            Some(before_stored),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns,
        ),
    )
    .await;
    let text = completed_text(&end);
    assert!(text.contains("resumed=false") && text.contains("PER_SESSION_COMPACT_SUMMARY"), "{text}");
    let after_session = world.agents.running(&thread()).expect("main session after compaction");
    let after_id = after_session.session_id.clone();
    assert_ne!(after_id, before_id, "compaction must open a fresh session id different from pre-compaction id");
    assert_ne!(after_id, sibling_id, "compaction session id must remain distinct from sibling");
    assert_eq!(recorded(&surface).session_id, after_id);

    let all_trees = recorded_server_trees(pid_dir.path());
    assert_eq!(all_trees.len(), 3, "sibling tree + old main tree + replacement main tree: {all_trees:?}");
    let main_trees: Vec<_> = all_trees.into_iter().filter(|tree| *tree != sibling_tree).collect();
    assert_eq!(main_trees.len(), 2);
    within("old main tree reaped", async {
        while live_tree_count(&main_trees) != 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert_eq!(world.server_temps().into_iter().filter(|temp| exists(temp)).count(), 2, "only sibling + replacement temp dirs survive");

    // Unrelated sibling never moved and continues on its original server process tree and session id.
    assert!(process_alive(&sibling_tree.0) && process_alive(&sibling_tree.1), "sibling tree stayed untouched");
    assert!(world.answer_in(&sibling, &in_sibling, "whoami").await.starts_with(&format!("session={sibling_id} ")));
    assert_eq!(world.agents.running(&sibling).expect("sibling still running").connection.handle(), sibling_conn.handle());
    assert_eq!(world.agents.running(&sibling).expect("sibling still running").session_id, sibling_id);

    within("shutdown", world.agents.shutdown()).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("tree reaped at shutdown", tree).await;
    }
}

/// Regression: during mid-turn compaction on `PerSessionServer`, the old session and its server process tree must stay
/// alive until the summary is saved (`compact_mid_turn` returns), and only then is the old tree reaped and replaced by
/// a single fresh tree with a fresh session id (never two concurrent trees for the thread, and `commit_final` once).
#[tokio::test]
async fn mid_turn_compaction_saves_summary_before_replacing_per_session_server_tree() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let (world, tools) =
        handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str), ("FAKE_AGENT_UNIQUE_SESSION_ID", "1")]));

    // Start the initial session and record its id and process tree.
    let before_surface = Surface::default();
    let before_end = world.ask(&before_surface, "whoami", Turns { calls: Some(tools.calls(&before_surface)), ..Turns::default() }).await;
    let before_session = world.agents.running(&thread()).expect("initial session");
    let before_id = before_session.session_id.clone();
    assert!(completed_text(&before_end).starts_with(&format!("session={before_id} ")), "{before_end:?}");
    let before_stored = recorded(&before_surface);
    let trees_before = recorded_server_trees(pid_dir.path());
    assert_eq!(trees_before.len(), 1);
    let old_tree = trees_before[0].clone();

    // Observe the live session and server trees from inside `compact_mid_turn` (while summary is being saved).
    let agents_during = world.agents.clone();
    let pid_dir_during = pid_dir.path().to_path_buf();
    let observed_during: Arc<Mutex<Option<(Option<String>, usize, bool)>>> = Arc::new(Mutex::new(None));
    let observed_during_ref = observed_during.clone();
    let on_summary: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        let running_id = agents_during.running(&thread()).map(|s| s.session_id.clone());
        let trees = recorded_server_trees(&pid_dir_during);
        let old_alive = process_alive(&old_tree.0) && process_alive(&old_tree.1);
        *observed_during_ref.lock().unwrap() = Some((running_id, trees.len(), old_alive));
    });

    // 260,000 tokens crosses the 256,000 capped window trigger.
    let surface = Surface::default();
    let turns = Turns {
        summary: Some(Ok("SAVED_FIRST_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        on_summary: Some(on_summary),
        ..Turns::default()
    };
    let end = within(
        "mid-turn compaction at window trigger",
        world.serve_with(
            &surface,
            json!({ "role": "user", "content": "midcompact 260000 1048576 read shell" }),
            Some(before_stored),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns,
        ),
    )
    .await;
    let text = completed_text(&end);
    assert!(text.contains("resumed=false") && text.contains("SAVED_FIRST_SUMMARY"), "{text}");
    assert_eq!(
        *observed_during.lock().unwrap(),
        Some((Some(before_id.clone()), 1, true)),
        "old session and its server tree must stay live with no replacement started until the summary is saved"
    );

    let after_session = world.agents.running(&thread()).expect("replacement session");
    assert_ne!(after_session.session_id, before_id, "replacement must open a fresh session id");
    assert_eq!(recorded(&surface).session_id, after_session.session_id);
    assert_eq!(surface.0.final_commits.lock().unwrap().len(), 1, "final reply must be saved exactly once");

    let all_trees = recorded_server_trees(pid_dir.path());
    assert_eq!(all_trees.len(), 2, "old tree + replacement tree: {all_trees:?}");
    within("old tree reaped after replacement", async {
        while live_tree_count(&all_trees) != 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;

    within("shutdown", world.agents.shutdown()).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("tree reaped at shutdown", tree).await;
    }
}

/// Regression: when mid-turn compaction fails on every route, the old `PerSessionServer` session and tree stay alive,
/// the failure is visible, the turn continues on the old session without a repeat compaction storm despite further
/// high `usage_update`s and tool calls, and the next turn compacts normally at the configured trigger (256,000).
#[tokio::test]
async fn mid_turn_compaction_failure_keeps_per_session_server_tree_and_continues_without_storm() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let (world, tools) = handing_in(World::official(&[
        ("FAKE_AGENT_RECOMPACT", "260000 1048576"),
        ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str),
        ("FAKE_AGENT_UNIQUE_SESSION_ID", "1"),
    ]));

    // Start the session before the turn that fails compaction.
    let init_surface = Surface::default();
    let init_end = world.ask(&init_surface, "whoami", Turns { calls: Some(tools.calls(&init_surface)), ..Turns::default() }).await;
    let init_session = world.agents.running(&thread()).expect("initial session");
    let init_id = init_session.session_id.clone();
    let init_conn = init_session.connection.clone();
    assert!(completed_text(&init_end).starts_with(&format!("session={init_id} ")), "{init_end:?}");
    let stored = recorded(&init_surface);
    let tree1 = recorded_server_trees(pid_dir.path())[0].clone();

    // Turn 1: crosses 256,000 trigger, every summary route fails; continuation emits 260,000 again
    // and runs `shell`, which must succeed on the same session with zero repeat compaction attempts.
    let surface1 = Surface::default();
    surface1.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let mid_compacts1 = Arc::new(AtomicUsize::new(0));
    let turns1 = Turns {
        mid_turn_summary: Some(Err("all summary routes failed")),
        calls: Some(tools.calls(&surface1)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts1.clone()),
        ..Turns::default()
    };
    let end1 = within(
        "turn continuing after failed mid-turn compaction",
        world.serve_with(
            &surface1,
            json!({ "role": "user", "content": "midcompact 260000 1048576 read shell" }),
            Some(stored.clone()),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns1,
        ),
    )
    .await;
    let text1 = completed_text(&end1);
    assert!(text1.contains(&format!("session={init_id}")) && text1.contains("continued-after-guard"), "turn must finish on old session: {text1}");
    assert_eq!(mid_compacts1.load(Ordering::SeqCst), 1, "failed mid-turn compaction must not storm on subsequent usage/tool updates");
    assert!(
        surface1.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::Failed))),
        "CompactStatus::Failed must be emitted: {:?}",
        surface1.events()
    );
    assert!(
        surface1
            .coded_notices()
            .iter()
            .any(|(_, payload)| { payload.code == "acp-mid-turn-summary-failed" && payload.detail.as_deref() == Some("all summary routes failed") }),
        "failure reason must be carried in coded warning notice detail: {:?}",
        surface1.coded_notices()
    );
    assert_eq!(surface1.0.final_commits.lock().unwrap().len(), 1, "final reply must be saved exactly once");

    let kept_session = world.agents.running(&thread()).expect("old session still running");
    assert_eq!(kept_session.session_id, init_id, "same session id kept");
    assert_eq!(kept_session.connection.handle(), init_conn.handle(), "same server connection kept");
    assert_eq!(recorded_server_trees(pid_dir.path()), vec![tree1.clone()], "no replacement tree started on compaction failure");
    assert!(process_alive(&tree1.0) && process_alive(&tree1.1), "original server tree stayed alive");

    // Turn 2: next turn follows the normal pre-turn schedule at the 256,000 trigger and succeeds.
    let surface2 = Surface::default();
    let turns2 = Turns {
        summary: Some(Ok("NEXT_TURN_SUMMARY")),
        auto_compact: true,
        last_context_tokens: Some(260_000),
        context_window: Some(1_048_576),
        ..Turns::default()
    };
    let end2 = within(
        "next turn pre-turn compaction at window trigger",
        world.serve_with(&surface2, json!({ "role": "user", "content": "whoami" }), Some(stored), Some("RULES"), "default", CancellationToken::new(), turns2),
    )
    .await;
    let text2 = completed_text(&end2);
    assert!(text2.contains("resumed=false") && text2.contains("NEXT_TURN_SUMMARY"), "{text2}");
    let after_session = world.agents.running(&thread()).expect("fresh session after next turn compaction");
    assert_ne!(after_session.session_id, init_id, "next turn compaction replaces the old session with a fresh id");
    assert_eq!(surface2.0.final_commits.lock().unwrap().len(), 1, "turn 2 final reply saved once");

    let all_trees = recorded_server_trees(pid_dir.path());
    assert_eq!(all_trees.len(), 2, "old tree replaced by one fresh tree: {all_trees:?}");
    within("old tree reaped after next-turn compaction", async {
        while live_tree_count(&all_trees) != 1 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;

    within("shutdown", world.agents.shutdown()).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("tree reaped at shutdown", tree).await;
    }
}

/// Regression: when pre-turn compaction fails in `begin()`, the turn keeps the old session and does not immediately
/// fire mid-turn compaction on the very first high `usage_update` of the same turn.
#[tokio::test]
async fn pre_turn_compaction_failure_does_not_immediately_storm_mid_turn() {
    let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_UNIQUE_SESSION_ID", "1")]));

    // Start initial session.
    let init_surface = Surface::default();
    let init_end = world.ask(&init_surface, "whoami", Turns { calls: Some(tools.calls(&init_surface)), ..Turns::default() }).await;
    let init_id = world.agents.running(&thread()).expect("initial session").session_id.clone();
    assert!(completed_text(&init_end).starts_with(&format!("session={init_id} ")), "{init_end:?}");
    let stored = recorded(&init_surface);

    // Pre-turn compaction fails at 260,000 >= 256,000; agent then reports 260,000 mid-turn and calls tools.
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Err("every route refused")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        last_context_tokens: Some(260_000),
        context_window: Some(1_048_576),
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };
    let end = within(
        "turn after failed pre-turn compaction",
        world.serve_with(
            &surface,
            json!({ "role": "user", "content": "midcompact 260000 1048576 read shell" }),
            Some(stored),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns,
        ),
    )
    .await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "turn must complete on the kept session: {end:?}");
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "mid-turn compaction must not fire right after pre-turn compaction failed");
    assert_eq!(world.logged("start acp"), 1, "original server tree must stay running");
    assert_eq!(world.agents.running(&thread()).expect("same session still running").session_id, init_id);
    assert!(
        surface.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::Failed))),
        "CompactStatus::Failed emitted for pre-turn failure: {:?}",
        surface.events()
    );

    // Same when pre-turn `compact()` returns `Ok(None)` (nothing to compact): must also suppress immediate mid-turn storm.
    let (world_none, tools_none) = handing_in(World::official(&[("FAKE_AGENT_UNIQUE_SESSION_ID", "1")]));
    let init_surface_none = Surface::default();
    let init_end_none = world_none.ask(&init_surface_none, "whoami", Turns { calls: Some(tools_none.calls(&init_surface_none)), ..Turns::default() }).await;
    let init_id_none = world_none.agents.running(&thread()).expect("initial session").session_id.clone();
    assert!(completed_text(&init_end_none).starts_with(&format!("session={init_id_none} ")), "{init_end_none:?}");
    let stored_none = recorded(&init_surface_none);

    let surface_none = Surface::default();
    surface_none.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let mid_compacts_none = Arc::new(AtomicUsize::new(0));
    let turns_none = Turns {
        summary: None,
        calls: Some(tools_none.calls(&surface_none)),
        auto_compact: true,
        last_context_tokens: Some(260_000),
        context_window: Some(1_048_576),
        mid_turn_compacts: Some(mid_compacts_none.clone()),
        ..Turns::default()
    };
    let end_none = within(
        "turn after pre-turn Ok(None) compaction",
        world_none.serve_with(
            &surface_none,
            json!({ "role": "user", "content": "midcompact 260000 1048576 read shell" }),
            Some(stored_none),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns_none,
        ),
    )
    .await;
    assert!(matches!(end_none, TurnEnd::Completed { .. }), "turn must complete on the kept session: {end_none:?}");
    assert_eq!(mid_compacts_none.load(Ordering::SeqCst), 0, "mid-turn compaction must not storm after pre-turn Ok(None)");
    assert_eq!(world_none.logged("start acp"), 1, "original server tree must stay running");
    assert_eq!(world_none.agents.running(&thread()).expect("same session still running").session_id, init_id_none);
}

/// Regression: when a completed Mixdog tool result crosses the mid-turn trigger and is withheld with a compaction
/// refusal, a subsequent compaction failure delivers that withheld tool result to the continuing agent on the same
/// session so it can proceed without losing or repeating the completed tool call.
#[tokio::test]
async fn mid_turn_compaction_failure_delivers_withheld_tool_result_to_continuing_session() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        mid_turn_summary: Some(Err("all summary routes failed")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };

    // 255,999 is 1 token under the 256,000 trigger; `slow`'s answer crosses 256,000 and is withheld.
    let release = async {
        surface.until_context(255_999).await;
        tools.release.add_permits(1);
    };
    let (end, ()) = tokio::join!(world.ask(&surface, "inflightcompact 255999 1048576 slow", turns), release);

    let text = completed_text(&end);
    assert!(text.contains("session=sess-1"), "turn must continue on the original session: {text}");
    assert!(text.contains("Completed tool result (slow)"), "continuation prompt must identify the withheld tool: {text}");
    assert!(text.contains("slow ended with"), "continuation prompt must carry the withheld tool's actual output: {text}");
    assert_eq!(world.logged("start acp"), 1, "failed compaction must not replace the server tree: {:?}", world.log());
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction must run once and not storm");
    let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
    assert_eq!(ran_tools, vec![SLOW.to_owned()], "completed tool must not be re-run");
    assert_eq!(surface.0.final_commits.lock().unwrap().len(), 1, "final reply must be saved once");
    assert!(surface.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::Failed))), "CompactStatus::Failed emitted: {:?}", surface.events());
    assert!(
        surface
            .coded_notices()
            .iter()
            .any(|(_, payload)| { payload.code == "acp-mid-turn-summary-failed" && payload.detail.as_deref() == Some("all summary routes failed") }),
        "coded warning notice emitted: {:?}",
        surface.coded_notices()
    );
}

/// Regression: a pre-turn compaction rollover in `begin()` initializes `after_rollover = true` in `serve_with_refusal`,
/// so if the fresh post-rollover session's first live `usage_update` is already at or over the trigger, mid-turn
/// rollover is disabled for the remainder of the turn instead of immediately rolling over a second time.
#[tokio::test]
async fn pre_turn_rollover_sets_after_rollover_guard_on_first_live_usage() {
    let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_UNIQUE_SESSION_ID", "1")]));

    // Start initial session.
    let init_surface = Surface::default();
    let init_end = world.ask(&init_surface, "whoami", Turns { calls: Some(tools.calls(&init_surface)), ..Turns::default() }).await;
    let init_id = world.agents.running(&thread()).expect("initial session").session_id.clone();
    assert!(completed_text(&init_end).starts_with(&format!("session={init_id} ")), "{init_end:?}");
    let stored = recorded(&init_surface);

    // Pre-turn compaction rolls over to a fresh session; the fresh session's very first live usage_update is already
    // 260,000 >= 256,000, so `after_rollover` must disable mid-turn rollover rather than rolling over again.
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("PRE_TURN_ROLLOVER_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        last_context_tokens: Some(260_000),
        context_window: Some(1_048_576),
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };
    let end = within(
        "turn after pre-turn rollover with high first usage",
        world.serve_with(
            &surface,
            json!({ "role": "user", "content": "midcompact 260000 1048576 read shell" }),
            Some(stored),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns,
        ),
    )
    .await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "fresh pre-turn rollover session must finish normally: {end:?}");
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "after_rollover must suppress mid-turn rollover when first live usage is already >= trigger");
    assert_eq!(world.logged("start acp"), 2, "only the pre-turn rollover should open a fresh server tree: {:?}", world.log());
    let after_id = world.agents.running(&thread()).expect("fresh session running").session_id.clone();
    assert_ne!(after_id, init_id, "pre-turn rollover opened a fresh session id");
    let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
    assert_eq!(ran_tools, vec!["read".to_owned(), "shell".to_owned()], "both tool rounds must complete without mid-turn cancellation");
}

/// An idle `PerSessionServer` session released via `release_idle` reaps its tree, then resumes its own session id on a
/// new tree keeping session grants and carried state; when resume fails, it runs one summary handover and opens fresh.
#[tokio::test]
async fn per_session_server_idle_resume_keeps_id_grants_and_carried_state_and_failed_resume_hands_over_once() {
    // 1. Successful idle resume preserves session id, permission grants, and carried attached-file state.
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let surface1 = Surface::default();
    surface1.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true, "remember": "session" })));
    let end1 =
        within("first permission turn", world.serve(&surface1, json!({ "role": "user", "content": "permission" }), None, "default", CancellationToken::new()))
            .await;
    assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");
    assert_eq!(surface1.0.asks.lock().unwrap().len(), 1, "first turn asked user once");

    let session1 = world.agents.running(&thread()).expect("session1");
    session1.keep_call("shell".into(), json!({ "command": "build" }), "task-42".into());
    let conn1 = session1.connection.clone();
    let tree1 = recorded_server_trees(pid_dir.path())[0].clone();
    assert!(process_alive(&tree1.0) && process_alive(&tree1.1));

    // Idle release reaps tree1 completely.
    world.agents.release_idle(&thread());
    within("tree1 exits on idle release", conn1.exited().cancelled()).await;
    wait_tree_reaped("tree1 reaped on idle release", tree1).await;
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));

    // Next turn resumes `sess-1` on a new server tree with grants and carried state intact.
    let surface2 = Surface::default();
    let end2 = within(
        "resumed permission turn",
        world.serve(&surface2, json!({ "role": "user", "content": "permission" }), Some("sess-1"), "default", CancellationToken::new()),
    )
    .await;
    assert!(matches!(end2, TurnEnd::Completed { .. }), "{end2:?}");
    assert_eq!(surface2.0.asks.lock().unwrap().len(), 0, "session grant survived idle resume without re-asking");
    let session2 = world.agents.running(&thread()).expect("session2");
    assert_ne!(session2.connection.handle(), conn1.handle(), "resumed on a fresh server tree");
    assert_eq!(session2.session_id, "sess-1", "resumed its own session id");
    assert_eq!(world.logged("session/resume sess-1"), 1, "{:?}", world.log());
    assert_eq!(session2.kept_call("shell", &json!({ "command": "build" }), |_| true).as_deref(), Some("task-42"), "carried state survived idle resume");
    assert!(world.answer_in(&thread(), &world.cwd(), "whoami").await.starts_with("session=sess-1 resumed=true"));
    let trees_after = recorded_server_trees(pid_dir.path());
    assert_eq!(trees_after.len(), 2);
    assert_eq!(live_tree_count(&trees_after), 1);
    within("resume world shutdown", world.agents.shutdown()).await;
    for tree in trees_after {
        wait_tree_reaped("resume tree reaped", tree).await;
    }

    // 2. Failed resume gets exactly one summary handover and opens a fresh id; the turn after does not summarize again.
    let fail_pids = tempfile::tempdir().expect("fail pid dir");
    let fail_pids_str = fail_pids.path().to_string_lossy().into_owned();
    let forgetting = World::official(&[("FAKE_AGENT_FORGETS", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &fail_pids_str)]);
    let first = within(
        "first forgetting turn",
        forgetting.serve(&Surface::default(), json!({ "role": "user", "content": "whoami" }), None, "default", CancellationToken::new()),
    )
    .await;
    assert!(completed_text(&first).starts_with("session=sess-1 resumed=false"), "{first:?}");
    let old_conn = forgetting.agents.running(&thread()).expect("old session").connection.clone();
    let old_tree = recorded_server_trees(fail_pids.path())[0].clone();
    forgetting.agents.release_idle(&thread());
    within("old tree exits", old_conn.exited().cancelled()).await;
    wait_tree_reaped("old tree reaped", old_tree).await;

    let summaries = Arc::new(AtomicUsize::new(0));
    let turns_resume = Turns { summary: Some(Ok("## User\nprior context")), hand_over_calls: Some(summaries.clone()), ..Turns::default() };
    let surface_fail = Surface::default();
    let resumed = within(
        "failed resume handover",
        forgetting.serve_with(
            &surface_fail,
            json!({ "role": "user", "content": "whoami" }),
            Some(held("sess-1")),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns_resume,
        ),
    )
    .await;
    let said = completed_text(&resumed);
    assert!(said.starts_with("session=sess-2 resumed=false") && said.contains("## User\nprior context"), "{resumed:?}");
    assert_eq!(summaries.load(Ordering::SeqCst), 1, "failed resume runs one summary handover");
    let rec = recorded(&surface_fail);
    assert_eq!(rec.session_id, "sess-2");

    // Follow-up turn on the newly opened session does not summarize a second time.
    let turns_next = Turns { summary: Some(Ok("## User\nshould not run")), hand_over_calls: Some(summaries.clone()), ..Turns::default() };
    let next = within(
        "post-handover turn",
        forgetting.serve_with(
            &Surface::default(),
            json!({ "role": "user", "content": "whoami" }),
            Some(rec),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            turns_next,
        ),
    )
    .await;
    assert!(completed_text(&next).starts_with("session=sess-2 "), "{next:?}");
    assert_eq!(summaries.load(Ordering::SeqCst), 1, "no second handover on the fresh session");
    within("forgetting shutdown", forgetting.agents.shutdown()).await;
    for tree in recorded_server_trees(fail_pids.path()) {
        wait_tree_reaped("forgetting tree reaped", tree).await;
    }
}

/// `release_idle_loaded` skips a session with a live pending approval, reaps the full process tree once idle for both
/// built-in ACP presets (`PerSessionServer` and `PerSession`), and resumes transparently keeping grants and carried state.
#[tokio::test]
async fn release_idle_loaded_preserves_pending_approval_reaps_both_builtin_presets_and_resumes_transparently() {
    // 1. `antigravity` (`PerSessionServer`): pending approval blocks loaded idle reap; once settled, reap kills the
    // whole server+helper tree and the next prompt resumes `sess-1` with grants and carried state intact.
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let official = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let (answer_tx, answer_rx) = tokio::sync::oneshot::channel();
    let surface1 = Surface::default();
    *surface1.0.approve_gate.lock().unwrap() = Some(answer_rx);
    let turn1 = official.serve(&surface1, json!({ "role": "user", "content": "permission" }), None, "default", CancellationToken::new());
    tokio::pin!(turn1);
    within("approval arrives", async {
        loop {
            let notified = surface1.0.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !surface1.0.asks.lock().unwrap().is_empty() {
                break;
            }
            tokio::select! {
                _ = &mut notified => {}
                end = &mut turn1 => panic!("turn ended before approval arrived: {end:?}"),
            }
        }
    })
    .await;

    // While waiting on the user's approval, loaded idle reap does not interrupt the live session: it is let go of, and
    // the end of the turn ends it, with nothing asking again.
    assert!(official.agents.release_idle_loaded(&thread()), "the release of the busy session is left to the end of its turn");
    let live = official.agents.running(&thread()).expect("session stays running during approval");
    assert!(!live.gone().is_cancelled());
    live.keep_call("shell".into(), json!({ "command": "check" }), "task-9".into());
    let conn1 = live.connection.clone();
    let tree1 = recorded_server_trees(pid_dir.path())[0].clone();
    assert!(process_alive(&tree1.0) && process_alive(&tree1.1));

    answer_tx.send(decided(json!({ "approved": true, "remember": "session" }))).expect("answer approval");
    let end1 = within("turn1 finishes after approval", turn1).await;
    assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");
    within("tree1 exits once the turn is over", conn1.exited().cancelled()).await;
    assert!(official.agents.running(&thread()).is_none());
    wait_tree_reaped("tree1 reaped on loaded idle release", tree1).await;

    // Next prompt transparently spawns a fresh tree and resumes `sess-1` with remembered grants and carried state.
    let surface2 = Surface::default();
    let end2 = within(
        "resumed official turn",
        official.serve(&surface2, json!({ "role": "user", "content": "permission" }), Some("sess-1"), "default", CancellationToken::new()),
    )
    .await;
    assert!(matches!(end2, TurnEnd::Completed { .. }), "{end2:?}");
    assert_eq!(surface2.0.asks.lock().unwrap().len(), 0, "session grant survived loaded idle reap");
    let resumed = official.agents.running(&thread()).expect("resumed official session");
    assert_ne!(resumed.connection.handle(), conn1.handle());
    assert_eq!(resumed.session_id, "sess-1");
    assert_eq!(official.logged("session/resume sess-1"), 1, "{:?}", official.log());
    assert_eq!(resumed.kept_call("shell", &json!({ "command": "check" }), |_| true).as_deref(), Some("task-9"));
    within("official shutdown", official.agents.shutdown()).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("official tree reaped", tree).await;
    }

    // 2. `antigravity-cli` (`PerSession`): loaded idle reap kills the agent and its child process, and the next prompt
    // resumes `sess-1` keeping session grants and carried state.
    let cli_pid_dir = tempfile::tempdir().expect("cli pid dir");
    let cli_pid_file = cli_pid_dir.path().join("child.pid");
    let cli = World::new(&[("FAKE_AGENT_CHILD_PID_FILE", &cli_pid_file.to_string_lossy())]);
    let cli_s1 = Surface::default();
    cli_s1.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true, "remember": "session" })));
    let cli_end1 =
        within("cli permission turn", cli.serve(&cli_s1, json!({ "role": "user", "content": "permission" }), None, "default", CancellationToken::new())).await;
    assert!(matches!(cli_end1, TurnEnd::Completed { .. }), "{cli_end1:?}");
    let cli_live = cli.agents.running(&thread()).expect("cli session");
    cli_live.keep_call("shell".into(), json!({ "command": "lint" }), "task-11".into());
    let cli_conn1 = cli_live.connection.clone();
    #[allow(clippy::disallowed_methods, reason = "test reads fake agent child PID file")]
    let cli_child_pid: u32 = std::fs::read_to_string(&cli_pid_file).expect("cli child pid").trim().parse().expect("pid");
    let cli_child = TrackedProc { pid: cli_child_pid, lock: std::path::PathBuf::from(format!("{}.lock", cli_pid_file.display())) };
    assert!(process_alive(&cli_child));

    assert!(cli.agents.release_idle_loaded(&thread()), "idle PerSession session is released");
    assert!(cli.agents.running(&thread()).is_none());
    within("cli conn1 exits", cli_conn1.exited().cancelled()).await;
    within("cli child reaped", async {
        while process_alive(&cli_child) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;

    let cli_s2 = Surface::default();
    let cli_end2 =
        within("resumed cli turn", cli.serve(&cli_s2, json!({ "role": "user", "content": "permission" }), Some("sess-1"), "default", CancellationToken::new()))
            .await;
    assert!(matches!(cli_end2, TurnEnd::Completed { .. }), "{cli_end2:?}");
    assert_eq!(cli_s2.0.asks.lock().unwrap().len(), 0, "cli session grant survived loaded idle reap");
    let cli_resumed = cli.agents.running(&thread()).expect("resumed cli session");
    assert_ne!(cli_resumed.connection.handle(), cli_conn1.handle());
    assert_eq!(cli_resumed.session_id, "sess-1");
    assert_eq!(cli.logged("session/resume"), 1, "{:?}", cli.log());
    assert_eq!(cli_resumed.kept_call("shell", &json!({ "command": "lint" }), |_| true).as_deref(), Some("task-11"));
    within("cli shutdown", cli.agents.shutdown()).await;
}

/// An agent let go of while busy (its thread unloaded or parked during a turn that waits on the user's approval) keeps
/// running through that turn, is ended with its whole process tree once the turn is over, and the thread's next turn
/// resumes the agent's own session with what the user approved for it.
#[tokio::test]
async fn an_agent_let_go_of_while_busy_is_ended_once_idle_and_its_next_turn_resumes_it() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let (answer_tx, answer_rx) = tokio::sync::oneshot::channel();
    let surface1 = Surface::default();
    *surface1.0.approve_gate.lock().unwrap() = Some(answer_rx);
    let turn1 = world.serve(&surface1, json!({ "role": "user", "content": "permission" }), None, "default", CancellationToken::new());
    tokio::pin!(turn1);
    within("approval arrives", async {
        loop {
            let notified = surface1.0.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !surface1.0.asks.lock().unwrap().is_empty() {
                break;
            }
            tokio::select! {
                _ = &mut notified => {}
                end = &mut turn1 => panic!("turn ended before approval arrived: {end:?}"),
            }
        }
    })
    .await;

    world.agents.release_idle(&thread());
    let live = world.agents.running(&thread()).expect("a session waiting on an approval stays");
    assert!(!live.gone().is_cancelled(), "nothing is ended while the turn waits on the user");
    let conn1 = live.connection.clone();
    let tree1 = recorded_server_trees(pid_dir.path())[0].clone();
    assert!(process_alive(&tree1.0) && process_alive(&tree1.1));

    answer_tx.send(decided(json!({ "approved": true, "remember": "session" }))).expect("answer approval");
    let end1 = within("turn1 finishes after approval", turn1).await;
    assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");
    within("the tree let go of while busy exits once idle", conn1.exited().cancelled()).await;
    wait_tree_reaped("tree1 reaped once idle", tree1).await;
    assert!(world.agents.running(&thread()).is_none());

    let surface2 = Surface::default();
    let end2 =
        within("resumed turn", world.serve(&surface2, json!({ "role": "user", "content": "permission" }), Some("sess-1"), "default", CancellationToken::new()))
            .await;
    assert!(matches!(end2, TurnEnd::Completed { .. }), "{end2:?}");
    assert_eq!(surface2.0.asks.lock().unwrap().len(), 0, "the session's approval survived the release");
    let resumed = world.agents.running(&thread()).expect("resumed session");
    assert_ne!(resumed.connection.handle(), conn1.handle(), "resumed on a new server tree");
    assert_eq!(resumed.session_id, "sess-1", "resumed its own session");
    assert_eq!(world.logged("session/resume sess-1"), 1, "{:?}", world.log());
    within("shutdown", world.agents.shutdown()).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("tree reaped at shutdown", tree).await;
    }
}

/// An abandoned prompt (unanswered cancel) is never reattached while its old host can still run it: the replacement
/// waits for the old server tree (and its helper) to finish exiting before spawning a new tree and fresh session.
#[tokio::test]
async fn per_session_server_abandoned_prompt_never_reattaches_while_old_host_can_run_it() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_SILENT_CANCEL", "1"), ("FAKE_AGENT_HOLD_EOF", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    world.agents.set_cancel_close_grace(Duration::from_millis(80));

    // Turn 1 hangs until cancelled, leaving an unanswered cancelled prompt on server 1.
    let first = world.hang_until_stopped(&Surface::default()).await;
    assert_eq!(first, TurnEnd::Interrupted);
    let stuck = world.agents.running(&thread()).expect("stuck session");
    assert!(stuck.holds_cancelled_prompt());
    let server1 = stuck.connection.clone();
    let tree1 = recorded_server_trees(pid_dir.path())[0].clone();
    assert!(process_alive(&tree1.0) && process_alive(&tree1.1));

    // Turn 2 starts: after cancel grace elapses, server 1 enters EOF close and pauses at `held eof`.
    // While server 1 is still alive, no replacement server may start.
    let surface2 = Surface::default();
    let turns = Turns { summary: Some(Ok("ABANDONED_HANDOFF")), ..Turns::default() };
    let next_turn = world.serve_with(
        &surface2,
        json!({ "role": "user", "content": "whoami" }),
        Some(held("sess-1")),
        Some("RULES"),
        "default",
        CancellationToken::new(),
        turns,
    );
    tokio::pin!(next_turn);
    let eof_gate = within("server 1 enters EOF", async {
        tokio::select! {
            end = &mut next_turn => panic!("replacement completed while old host was still alive: {end:?}"),
            (_, gate) = world.events.after("held eof ") => gate,
        }
    })
    .await;
    // Give the replacement task a tick to confirm it stays parked on `await_thread_stops` while old host lives.
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(world.logged("start acp"), 1, "no replacement server starts while old host can still run: {:?}", world.log());
    assert!(process_alive(&tree1.0) && process_alive(&tree1.1), "old host tree is still alive at held eof");

    // Once the old host finishes exiting, the replacement spawns a fresh tree and opens a fresh session with handoff.
    drop(eof_gate);
    let end2 = within("replacement turn finishes", &mut next_turn).await;
    let said = completed_text(&end2);
    assert!(said.contains("resumed=false") && said.contains("ABANDONED_HANDOFF"), "{end2:?}");
    assert_eq!(world.logged("session/resume"), 0, "abandoned prompt session id is never resumed: {:?}", world.log());
    assert_eq!(world.logged("start acp"), 2, "{:?}", world.log());
    within("server 1 exited", server1.exited().cancelled()).await;
    wait_tree_reaped("tree1 reaped", tree1).await;
    assert_ne!(world.agents.running(&thread()).expect("new session").connection.handle(), server1.handle());

    // Release server 2 cleanly (releasing its own `held eof` gate).
    let shutdown = world.agents.shutdown();
    let release_eof = async {
        let (_, gate) = world.events.after("held eof ").await;
        drop(gate);
    };
    within("shutdown", async { tokio::join!(shutdown, release_eof) }).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("tree reaped", tree).await;
    }
}

/// Sign-out on `PerSessionServer` gates concurrent opens, sends `logout` once, and awaits every old-account server
/// tree (including helpers and temp dirs) before removing sign-in credentials.
#[tokio::test]
async fn per_session_server_sign_out_gates_opens_logs_out_once_and_awaits_old_trees_before_clearing_credentials() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_HOLD_EOF", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    assert_eq!(world.checked().await["state"], "ready");

    let (a, b, c) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"), ThreadId::from("sess_c"));
    world.answer_in(&a, &world.folder("a"), "whoami").await;
    world.answer_in(&b, &world.folder("b"), "whoami").await;
    let trees = recorded_server_trees(pid_dir.path());
    assert_eq!(trees.len(), 2);
    assert_eq!(live_tree_count(&trees), 2);
    let settings_file = home_of(world.dir.path(), "antigravity").join("antigravity-acp").join("settings.json");
    assert!(exists(&settings_file) && credential_of(&world).is_some(), "sign-in files exist before sign-out");

    let signing_out = world.agents.sign_out(&world.preset);
    tokio::pin!(signing_out);
    // Both old-account trees receive EOF and pause at `held eof`.
    let (gate1, gate2) = within("both trees enter EOF", async {
        tokio::select! {
            done = &mut signing_out => panic!("sign_out finished before old trees exited: {done:?}"),
            gates = async {
                let (_, g1) = world.events.after("held eof ").await;
                let (_, g2) = world.events.after("held eof ").await;
                (g1, g2)
            } => gates,
        }
    })
    .await;

    // While old-account trees are still exiting: concurrent opens are gated, and Mixdog's sign-in cleanup
    // (`forget_sign_in`, which removes `settings.json` and `acp_token.json`) has not run yet.
    let gated = world.agents.session(&c, &world.preset, world.folder("c"), None, None).await;
    assert!(gated.is_err(), "concurrent open during sign-out must be rejected");
    assert!(exists(&settings_file), "sign-in files must not be cleared by forget_sign_in while old-account trees are still alive");
    assert_eq!(live_tree_count(&trees), 2, "both old trees still alive while held");

    // Release both old-account trees; sign-out now finishes, logs out once, and clears all sign-in files.
    drop(gate1);
    drop(gate2);
    assert_eq!(within("sign_out finishes", &mut signing_out).await, Ok(()));
    assert_eq!(world.logged("logout"), 1, "logout sent once across multiple running servers: {:?}", world.log());
    assert_eq!(world.logged("start acp"), 2, "no extra server spawned for logout when servers were running: {:?}", world.log());
    assert!(!exists(&settings_file) && credential_of(&world).is_none(), "sign-in files removed after all old trees exited");
    for tree in trees {
        wait_tree_reaped("old account tree reaped", tree).await;
    }
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));
}

/// App shutdown (`Agents::shutdown`) on `PerSessionServer` rejects new starts and awaits opening, running, and
/// already-stopping trees (including helper children and unpack temp dirs) before resolving.
#[tokio::test]
async fn per_session_server_app_stop_rejects_starts_and_awaits_opening_running_and_stopping_trees() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_HOLD_EOF", "1"), ("FAKE_AGENT_HOLD_NEW", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let (a, b, c, d) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"), ThreadId::from("sess_c"), ThreadId::from("sess_d"));

    // Open A and B (releasing each one's held session/new gate so they reach live state).
    let open_a = world.agents.session(&a, &world.preset, world.folder("a"), None, None);
    let release_a = async {
        let (_, gate) = world.events.after("held session/new ").await;
        drop(gate);
    };
    let (res_a, ()) = within("open A", async { tokio::join!(open_a, release_a) }).await;
    assert!(res_a.is_ok(), "{:?}", res_a.err());

    let open_b = world.agents.session(&b, &world.preset, world.folder("b"), None, None);
    let release_b = async {
        let (_, gate) = world.events.after("held session/new ").await;
        drop(gate);
    };
    let (res_b, ()) = within("open B", async { tokio::join!(open_b, release_b) }).await;
    assert!(res_b.is_ok(), "{:?}", res_b.err());

    // Tree A enters stopping state (`release` -> paused at `held eof`).
    world.agents.release(&a);
    let (_, eof_a) = within("A enters EOF", world.events.after("held eof ")).await;

    // Tree C enters opening state (paused at `held session/new`).
    let opening_c = world.agents.session(&c, &world.preset, world.folder("c"), None, None);
    tokio::pin!(opening_c);
    let _hold_new_c = within("C reaches session/new", async {
        tokio::select! {
            res = &mut opening_c => panic!("C opened while held: {:?}", res.err()),
            (_, gate) = world.events.after("held session/new ") => gate,
        }
    })
    .await;

    let trees = recorded_server_trees(pid_dir.path());
    assert_eq!(trees.len(), 3, "stopping A + running B + opening C = 3 trees: {trees:?}");
    assert_eq!(live_tree_count(&trees), 3);

    // Start app shutdown: B (running) and C (opening) both receive EOF and pause at `held eof`.
    let shutdown = world.agents.shutdown();
    tokio::pin!(shutdown);
    let (eof_b, eof_c) = within("B and C enter EOF on shutdown", async {
        tokio::select! {
            () = &mut shutdown => panic!("shutdown resolved while trees were still stopping"),
            gates = async {
                let (_, g1) = world.events.after("held eof ").await;
                let (_, g2) = world.events.after("held eof ").await;
                (g1, g2)
            } => gates,
        }
    })
    .await;

    // New starts during/after shutdown are rejected immediately, and shutdown stays pending while any tree lives.
    let late = world.agents.session(&d, &world.preset, world.folder("d"), None, None).await;
    assert!(matches!(late, Err(Refusal::Closed)), "start after shutdown must be refused: {:?}", late.err());
    tokio::select! {
        () = &mut shutdown => panic!("shutdown must await all three trees"),
        () = tokio::time::sleep(Duration::from_millis(60)) => {}
    }

    // Release all three trees (stopping A, running B, opening C); shutdown resolves once all exit.
    drop(eof_a);
    drop(eof_b);
    drop(eof_c);
    within("shutdown completes", &mut shutdown).await;
    let res_c = within("opening C finishes", &mut opening_c).await;
    assert!(matches!(res_c, Err(Refusal::Closed)), "opening C refused on shutdown: {:?}", res_c.err());

    for tree in trees {
        wait_tree_reaped("tree reaped at shutdown", tree).await;
    }
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));
    assert!(world.processes.list().iter().all(|process| process.exit == Some(CLOSED)), "{:?}", world.log());
}

/// Prewarm (`start_ahead`) spawns zero processes for `PerSessionServer`, a quota read is the answer of a server of its
/// own that ends with it, never a session added to a live dedicated server nor the CLI's report, and failed or cancelled
/// opens reap their trees cleanly.
#[tokio::test]
async fn per_session_server_prewarm_quota_and_failed_or_cancelled_opens_leave_no_leaked_trees() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)], |_, _| {});
    let cli = world.agents.presets().iter().find(|p| p.id == "antigravity-cli").expect("cli preset").clone();
    assert!(matches!(within("official look", world.agents.look(&world.preset)).await, Some(Readiness::Ready { .. })));
    assert!(matches!(within("cli look", world.agents.look(&cli)).await, Some(Readiness::Ready { .. })));

    // 1. Prewarm (`start_ahead`) is a no-op for `PerSessionServer` (baseline after `look(&cli)`'s probe).
    let starts_before = world.logged("start acp");
    let opens_before = world.logged("session/new");
    let trees_before = recorded_server_trees(pid_dir.path()).len();
    let a = ThreadId::from("sess_a");
    world.agents.start_ahead(&a, &world.preset);
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(world.logged("start acp"), starts_before, "prewarm must not start a PerSessionServer: {:?}", world.log());
    assert_eq!(recorded_server_trees(pid_dir.path()).len(), trees_before, "prewarm must not spawn any tree");

    // 2. A quota read while a dedicated server session is live is the answer of a server started for it, whose tree ends
    // with the read; the live tree is given no second session, and the CLI's report, of the CLI's own sign-in, does not
    // stand in for the server's.
    assert!(world.answer_in(&a, &world.cwd(), "whoami").await.starts_with("session=sess-1 "));
    let conn_a = world.agents.running(&a).expect("a's session").connection.clone();
    let trees_live = recorded_server_trees(pid_dir.path());
    within("quota read", world.agents.usage(&world.preset)).await.expect("the server is asked").expect("the report");
    assert_eq!((world.logged("usage"), world.logged("usage prompt")), (0, 1), "no CLI report was run for the server: {:?}", world.log());
    assert_eq!(world.logged("session/new"), opens_before + 2, "the thread's session and the quota server's: {:?}", world.log());
    assert_eq!(world.logged("start acp"), starts_before + 2, "one server started for the quota: {:?}", world.log());
    for tree in recorded_server_trees(pid_dir.path()).into_iter().filter(|tree| !trees_live.contains(tree)) {
        wait_tree_reaped("the quota server's tree", tree).await;
    }
    assert!(!conn_a.exited().is_cancelled(), "live session tree unaffected by quota read");
    within("quota world shutdown", world.agents.shutdown()).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("quota tree reaped", tree).await;
    }

    // 3. Failed `session/new` reaps its dedicated server tree, helper child, and temp dir.
    let fail_pids = tempfile::tempdir().expect("fail pid dir");
    let fail_pids_str = fail_pids.path().to_string_lossy().into_owned();
    let failing = World::official(&[("FAKE_AGENT_FAIL_NEW", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &fail_pids_str)]);
    let err = within("failed open", failing.agents.session(&thread(), &failing.preset, failing.cwd(), None, None)).await;
    assert!(matches!(err, Err(Refusal::Fault(_))), "failed session/new returns fault: {:?}", err.err());
    within("failing shutdown", failing.agents.shutdown()).await;
    let fail_trees = recorded_server_trees(fail_pids.path());
    assert_eq!(fail_trees.len(), 1);
    wait_tree_reaped("failed open tree reaped", &fail_trees[0]).await;
    assert!(failing.server_temps().iter().all(|temp| !exists(temp)));

    // 4. Cancelled open (dropped while `session/new` is silent) reaps its server tree, helper child, and temp dir.
    let cancel_pids = tempfile::tempdir().expect("cancel pid dir");
    let cancel_pids_str = cancel_pids.path().to_string_lossy().into_owned();
    let silent = World::official(&[("FAKE_AGENT_SILENT_NEW", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &cancel_pids_str)]);
    {
        let tid = thread();
        let opening = silent.agents.session(&tid, &silent.preset, silent.cwd(), None, None);
        tokio::pin!(opening);
        within("silent open reaches session/new", async {
            tokio::select! {
                res = &mut opening => panic!("silent session/new answered unexpectedly: {:?}", res.err()),
                () = silent.logs("session/new") => {}
            }
        })
        .await;
    }
    let cancel_trees = recorded_server_trees(cancel_pids.path());
    assert_eq!(cancel_trees.len(), 1);
    wait_tree_reaped("cancelled open tree reaped", &cancel_trees[0]).await;
    within("silent shutdown", silent.agents.shutdown()).await;
    assert!(silent.server_temps().iter().all(|temp| !exists(temp)));
    assert!(silent.processes.list().iter().all(|process| process.exit == Some(CLOSED)), "{:?}", silent.log());
}

/// Sign-out racing app stop: a temporary logout server started when no session is running is tracked in `own_servers`
/// and awaited through exit by `Agents::shutdown`, and no logout server can start after shutdown completes.
#[tokio::test]
async fn per_session_server_sign_out_logout_server_is_awaited_by_app_stop() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_HOLD_INIT", "1"), ("FAKE_AGENT_HOLD_EOF", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);

    assert_eq!(world.checked().await["state"], "ready");

    // Start sign_out with zero running sessions so it spawns a dedicated temporary logout server.
    let signing_out = world.agents.sign_out(&world.preset);
    tokio::pin!(signing_out);
    let init_gate = within("logout server reaches initialize", async {
        tokio::select! {
            done = &mut signing_out => panic!("sign_out finished while logout init was held: {done:?}"),
            gate = world.events.told("held initialize") => gate,
        }
    })
    .await;

    // App shutdown starts while the logout server is active: shutdown cancels it and must wait for its EOF exit.
    let shutdown = world.agents.shutdown();
    tokio::pin!(shutdown);
    let eof_gate = within("logout server receives EOF on shutdown", async {
        tokio::select! {
            () = &mut shutdown => panic!("shutdown resolved while logout server was still running"),
            (_, gate) = world.events.after("held eof ") => gate,
        }
    })
    .await;
    drop(init_gate);

    // Shutdown stays pending while the logout server is held at EOF.
    tokio::select! {
        () = &mut shutdown => panic!("shutdown must await logout server tree exit"),
        () = tokio::time::sleep(Duration::from_millis(60)) => {}
    }

    // Releasing the logout server lets shutdown and sign_out finish cleanly with zero surviving trees or temp dirs.
    drop(eof_gate);
    within("shutdown completes after logout server exits", &mut shutdown).await;
    assert!(within("sign_out finishes with error on shutdown", &mut signing_out).await.is_err());
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("logout tree reaped", tree).await;
    }
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));

    // Calling sign_out again after shutdown spawns nothing.
    let starts_before = world.logged("start acp");
    assert!(world.agents.sign_out(&world.preset).await.is_err());
    assert_eq!(world.logged("start acp"), starts_before, "no logout server may start after shutdown");
}

/// App stop arriving during sign-out must not let `sign_out` bypass unfinished stops and clear credentials while
/// old-account trees are still running.
#[tokio::test]
async fn per_session_server_app_stop_during_sign_out_never_clears_credentials_while_old_trees_run() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_HOLD_EOF", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    assert_eq!(world.checked().await["state"], "ready");

    let (a, b) = (ThreadId::from("sess_so_a"), ThreadId::from("sess_so_b"));
    world.answer_in(&a, &world.folder("a"), "whoami").await;
    world.answer_in(&b, &world.folder("b"), "whoami").await;
    let trees = recorded_server_trees(pid_dir.path());
    assert_eq!(trees.len(), 2);
    let settings_file = home_of(world.dir.path(), "antigravity").join("antigravity-acp").join("settings.json");
    assert!(exists(&settings_file), "settings.json exists before sign-out");

    // Start sign_out: both old-account trees enter EOF and pause at `held eof`.
    let signing_out = world.agents.sign_out(&world.preset);
    tokio::pin!(signing_out);
    let (gate1, gate2) = within("both trees enter EOF", async {
        tokio::select! {
            done = &mut signing_out => panic!("sign_out finished while trees held: {done:?}"),
            gates = async {
                let (_, g1) = world.events.after("held eof ").await;
                let (_, g2) = world.events.after("held eof ").await;
                (g1, g2)
            } => gates,
        }
    })
    .await;

    // App stop arrives while sign_out is awaiting old-account trees: shutdown must NOT drain `stops` out from under
    // sign_out, so credentials remain intact while the old trees are still alive.
    let shutdown = world.agents.shutdown();
    tokio::pin!(shutdown);
    tokio::select! {
        () = &mut shutdown => panic!("shutdown resolved while old trees were held at EOF"),
        done = &mut signing_out => panic!("sign_out resolved while old trees were held at EOF: {done:?}"),
        () = tokio::time::sleep(Duration::from_millis(80)) => {}
    }
    assert!(exists(&settings_file), "credentials must not be cleared while old-account trees still run");
    assert_eq!(live_tree_count(&trees), 2, "both old trees still alive");

    // Release both trees: both shutdown and sign_out now complete cleanly without spawning a post-shutdown probe.
    let starts_before_release = world.logged("start acp");
    drop(gate1);
    drop(gate2);
    within("shutdown and sign_out finish", async {
        let ((), res) = tokio::join!(&mut shutdown, &mut signing_out);
        assert_eq!(res, Ok(()));
    })
    .await;
    for tree in trees {
        wait_tree_reaped("old tree reaped", tree).await;
    }
    assert!(!exists(&settings_file), "credentials cleared once old trees exited");
    assert_eq!(world.logged("start acp"), starts_before_release, "sign_out must not spawn a probe after shutdown");
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));
}

/// Two opens of the same thread in a row: the second open synchronously closes the superseded open's server tree and
/// waits for it to exit before starting its replacement, so one thread never has two live trees at once.
#[tokio::test]
async fn per_session_server_superseded_thread_open_exits_before_replacement_starts() {
    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_HOLD_NEW", "1"), ("FAKE_AGENT_HOLD_EOF", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let tid = ThreadId::from("sess_superseded");
    let cwd = world.folder("superseded");

    // Start open #1 and pause it inside `session/new` (one live server tree).
    let open1 = world.agents.session(&tid, &world.preset, cwd.clone(), None, None);
    tokio::pin!(open1);
    let hold_new_1 = within("open #1 reaches session/new", async {
        tokio::select! {
            res = &mut open1 => panic!("open #1 answered while held: {:?}", res.err()),
            (_, gate) = world.events.after("held session/new ") => gate,
        }
    })
    .await;
    let trees_1 = recorded_server_trees(pid_dir.path());
    assert_eq!(trees_1.len(), 1, "open #1 spawned one tree");

    // Start open #2 for the SAME thread while open #1's future has not been polled again: `begin_opening` closes open #1's
    // tree immediately, and open #2 must wait for tree #1 to exit before starting tree #2.
    let open2 = world.agents.session(&tid, &world.preset, cwd.clone(), None, None);
    tokio::pin!(open2);
    let eof_1 = within("open #1 tree enters EOF when superseded", async {
        tokio::select! {
            res = &mut open2 => panic!("open #2 finished while tree #1 was held at EOF: {:?}", res.err()),
            (_, gate) = world.events.after("held eof ") => gate,
        }
    })
    .await;

    // While tree #1 is still exiting, open #2 must not spawn a second server tree.
    tokio::select! {
        res = &mut open2 => panic!("open #2 finished while tree #1 was still alive: {:?}", res.err()),
        () = tokio::time::sleep(Duration::from_millis(80)) => {}
    }
    assert_eq!(recorded_server_trees(pid_dir.path()).len(), 1, "no replacement server may start while superseded tree is alive");

    // Release tree #1; open #2 now spawns tree #2, reaches `session/new`, and completes cleanly.
    drop(hold_new_1);
    drop(eof_1);
    let hold_new_2 = within("open #2 reaches session/new after tree #1 exits", async {
        tokio::select! {
            res = &mut open2 => panic!("open #2 answered while held: {:?}", res.err()),
            (_, gate) = world.events.after("held session/new ") => gate,
        }
    })
    .await;
    wait_tree_reaped("superseded tree #1 already gone when tree #2 starts", &trees_1[0]).await;
    drop(hold_new_2);
    assert!(within("open #2 succeeds", &mut open2).await.is_ok());
    assert!(matches!(within("open #1 returns closed", &mut open1).await, Err(Refusal::Closed)));

    let all_trees = recorded_server_trees(pid_dir.path());
    assert_eq!(all_trees.len(), 2);
    assert_eq!(live_tree_count(&all_trees), 1, "only replacement tree lives");

    let shutdown = world.agents.shutdown();
    let release_eof_2 = async {
        let (_, gate) = world.events.after("held eof ").await;
        drop(gate);
    };
    within("shutdown", async { tokio::join!(shutdown, release_eof_2) }).await;
    for tree in all_trees {
        wait_tree_reaped("tree reaped at shutdown", tree).await;
    }
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));
}

/// Short-lived search and image sessions run back to back on `PerSessionServer` wait for the previous ephemeral tree
/// to finish stopping before starting the next server, so trees never overlap or accumulate under repetition.
#[tokio::test]
async fn per_session_server_back_to_back_search_and_image_serialize_stopping_trees() {
    use mixdog_tools::web::AcpSearchBackend;
    use mixdog_tools::web::AcpSearchRequest;

    let pid_dir = tempfile::tempdir().expect("pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_HOLD_EOF", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let search = mixdog_acp::search::AgentWebSearch::new(world.agents.clone());
    let image = mixdog_acp::image::AgentImageGen::new(world.agents.clone());

    let make_search = || AcpSearchRequest {
        provider: "acp-antigravity".into(),
        model: "default".into(),
        effort: None,
        query: "whoami".into(),
        site: None,
        locale: None,
        max_results: 5,
        context_size: "low".into(),
    };

    // Search #1 completes and its tree pauses at `held eof`.
    let reply1 = within("search #1", search.search(make_search(), &CancellationToken::new())).await.expect("search #1");
    assert!(!reply1.answer.is_empty());
    let (_, eof_1) = within("search #1 enters EOF", world.events.after("held eof ")).await;
    let trees_after_1 = recorded_server_trees(pid_dir.path());
    assert_eq!(trees_after_1.len(), 1);

    // Search #2 starts back to back while tree #1 is still stopping: it must wait and not spawn tree #2 yet.
    let search2_cancel = CancellationToken::new();
    let search2 = search.search(make_search(), &search2_cancel);
    tokio::pin!(search2);
    tokio::select! {
        res = &mut search2 => panic!("search #2 finished while search #1 tree was still stopping: {res:?}"),
        () = tokio::time::sleep(Duration::from_millis(80)) => {}
    }
    assert_eq!(recorded_server_trees(pid_dir.path()).len(), 1, "search #2 must not overlap with stopping search #1 tree");

    // Releasing tree #1 lets search #2 spawn tree #2 and finish; tree #2 then enters EOF.
    drop(eof_1);
    let reply2 = within("search #2 completes", &mut search2).await.expect("search #2");
    assert!(!reply2.answer.is_empty());
    wait_tree_reaped("search #1 tree gone", &trees_after_1[0]).await;
    let (_, eof_2) = within("search #2 enters EOF", world.events.after("held eof ")).await;
    assert_eq!(recorded_server_trees(pid_dir.path()).len(), 2);

    // Back-to-back image generation while search #2's tree is still stopping must also wait without overlapping.
    let img_cancel = CancellationToken::new();
    let img = image.generate(
        mixdog_acp::image::AcpImageRequest {
            provider: "acp-antigravity".into(),
            prompt: "a sunset over mountains".into(),
            aspect_ratio: Some("16:9".into()),
            references: Vec::new(),
        },
        &img_cancel,
    );
    tokio::pin!(img);
    tokio::select! {
        res = &mut img => panic!("image gen finished while search #2 tree was still stopping: {res:?}"),
        () = tokio::time::sleep(Duration::from_millis(80)) => {}
    }
    assert_eq!(recorded_server_trees(pid_dir.path()).len(), 2, "image gen must not overlap with stopping search #2 tree");

    // Releasing tree #2 lets image gen spawn tree #3 and finish; releasing tree #3 leaves zero live trees.
    drop(eof_2);
    let generated = within("image gen completes", &mut img).await.expect("image gen");
    assert!(!generated.bytes.is_empty());
    let (_, eof_3) = within("image tree enters EOF", world.events.after("held eof ")).await;
    drop(eof_3);

    within("shutdown", world.agents.shutdown()).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("ephemeral tree reaped", tree).await;
    }
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));
}

/// When a server root exits promptly on EOF while its helper child outlives it (holding a file inside the unpack
/// folder), graceful close must not report finished while the tree's job still has processes, must reap any helper
/// remaining after the grace period, and must remove the unpack folder afterward.
#[tokio::test]
async fn per_session_server_graceful_close_awaits_and_reaps_helper_outliving_root() {
    // 1. Helper outlives root briefly (300 ms, within grace) while holding an unpacked file: stop awaits the helper
    // and then removes the temp dir cleanly.
    {
        let pid_dir = tempfile::tempdir().expect("delay pid dir");
        let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
        let world = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str), ("FAKE_AGENT_ORPHAN_HELPER", "delay:300")]);
        let a = ThreadId::from("sess_orphan_delay");
        assert!(world.answer_in(&a, &world.folder("delay"), "whoami").await.starts_with("session=sess-1 "));
        let conn = world.agents.running(&a).expect("session").connection.clone();
        let trees = recorded_server_trees(pid_dir.path());
        assert_eq!(trees.len(), 1);
        let (root_pid, helper_pid) = &trees[0];
        assert!(process_alive(root_pid) && process_alive(helper_pid));

        world.agents.release(&a);
        // Wait for root to exit first; while helper still lives, `exited` must not have fired yet.
        within("root exits promptly", async {
            while process_alive(root_pid) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        if process_alive(helper_pid) {
            assert!(!conn.exited().is_cancelled(), "stop must not report finished while helper outlives root");
        }
        within("graceful stop finishes after delayed helper exits", conn.exited().cancelled()).await;
        assert!(!process_alive(helper_pid), "helper must be gone when stop reports finished");
        assert!(!world.processes.tree_alive(conn.handle()), "job/containment must be empty");
        assert!(world.server_temps().iter().all(|temp| !exists(temp)), "unpack temp dir removed after helper exited");
        within("delay world shutdown", world.agents.shutdown()).await;
    }

    // 2. Helper outlives root and never exits on its own (holding an unpacked file): stop stays pending while helper
    // lives, then kills the tree after the grace period and removes the unpack temp dir cleanly.
    {
        let pid_dir = tempfile::tempdir().expect("hang pid dir");
        let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
        let world = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str), ("FAKE_AGENT_ORPHAN_HELPER", "hang")]);
        world.agents.set_server_grace(Duration::from_secs(1));
        let b = ThreadId::from("sess_orphan_hang");
        assert!(world.answer_in(&b, &world.folder("hang"), "whoami").await.starts_with("session=sess-1 "));
        let conn = world.agents.running(&b).expect("session").connection.clone();
        let trees = recorded_server_trees(pid_dir.path());
        assert_eq!(trees.len(), 1);
        let (root_pid, helper_pid) = &trees[0];
        assert!(process_alive(root_pid) && process_alive(helper_pid));

        world.agents.release(&b);
        within("root exits promptly on EOF", async {
            while process_alive(root_pid) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(process_alive(helper_pid), "hung helper outlived root");
        assert!(!conn.exited().is_cancelled(), "stop must not report finished while hung helper still lives in job");

        // After the 1 s grace, kill_tree ends the surviving helper and removes the unpack temp folder.
        within("graceful stop reaps hung helper after grace", conn.exited().cancelled()).await;
        assert!(!process_alive(helper_pid), "hung helper must be reaped after grace");
        assert!(!world.processes.tree_alive(conn.handle()), "job/containment must be empty after kill_tree");
        assert!(world.server_temps().iter().all(|temp| !exists(temp)), "unpack temp dir removed once helper was killed");
        within("hang world shutdown", world.agents.shutdown()).await;
    }
}

/// Prewarming standby for `ProcessScope::PerSessionServer` caps at 1 server tree, `start_ahead` stays a no-op,
/// claiming a ready standby skips spawn + `initialize` without auto-spawning a replacement, additional concurrent
/// sessions cold-start normally, and ephemeral (`search`) runs never claim standby.
#[tokio::test]
async fn per_session_server_standby_cap_one_and_claim_skips_spawn_and_initialize() {
    use mixdog_tools::web::AcpSearchBackend;
    use mixdog_tools::web::AcpSearchRequest;

    let pid_dir = tempfile::tempdir().expect("standby cap pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let _ = world.checked().await;

    // Repeated warm_standby / sync_standby calls and start_ahead must spawn at most 1 standby server tree.
    world.agents.warm_standby(&world.preset);
    world.agents.warm_standby(&world.preset);
    world.agents.sync_standby(&[world.preset.provider.clone()]);
    world.agents.start_ahead(&ThreadId::from("sess_ahead_noop"), &world.preset);

    world.logs("initialize").await;
    within("standby tree recorded", async {
        while recorded_server_trees(pid_dir.path()).is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert_eq!(world.logged("start acp"), 1, "standby cap must stay 1: {:?}", world.log());
    assert_eq!(world.logged("initialize"), 1, "standby initializes once: {:?}", world.log());
    assert_eq!(recorded_server_trees(pid_dir.path()).len(), 1);

    // Thread A claims the ready standby: no second spawn or initialize occurs, and no replacement standby auto-spawns.
    let a = ThreadId::from("sess_standby_a");
    assert!(world.answer_in(&a, &world.folder("a"), "whoami").await.starts_with("session=sess-1 "));
    assert_eq!(world.logged("start acp"), 1, "claiming ready standby skipped spawn: {:?}", world.log());
    assert_eq!(world.logged("initialize"), 1, "claiming ready standby skipped initialize: {:?}", world.log());
    assert_eq!(recorded_server_trees(pid_dir.path()).len(), 1);

    // Thread B cold-starts normally because claiming A did not auto-spawn another standby.
    let b = ThreadId::from("sess_standby_b");
    assert!(world.answer_in(&b, &world.folder("b"), "whoami").await.starts_with("session=sess-1 "));
    assert_eq!(world.logged("start acp"), 2, "second concurrent session cold-started: {:?}", world.log());
    assert_eq!(world.logged("initialize"), 2, "{:?}", world.log());

    // Prewarm a fresh standby (#3), then run ephemeral search: search must never claim standby #3 (it spawns #4),
    // leaving standby #3 ready for Thread C without spawning #5.
    world.agents.warm_standby(&world.preset);
    within("standby #3 initialized", async {
        while world.logged("initialize") < 3 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let search = mixdog_acp::search::AgentWebSearch::new(world.agents.clone());
    let search_reply = within(
        "ephemeral search",
        search.search(
            AcpSearchRequest {
                provider: world.preset.provider.clone(),
                model: "default".into(),
                effort: None,
                query: "whoami".into(),
                site: None,
                locale: None,
                max_results: 5,
                context_size: "low".into(),
            },
            &CancellationToken::new(),
        ),
    )
    .await
    .expect("ephemeral search");
    assert!(!search_reply.answer.is_empty());
    assert_eq!(world.logged("start acp"), 4, "ephemeral search spawned its own tree without claiming standby: {:?}", world.log());

    let c = ThreadId::from("sess_standby_c");
    assert!(world.answer_in(&c, &world.folder("c"), "whoami").await.starts_with("session=sess-1 "));
    assert_eq!(world.logged("start acp"), 4, "thread C claimed untouched standby #3: {:?}", world.log());
    assert_eq!(world.logged("initialize"), 4, "{:?}", world.log());

    within("shutdown", world.agents.shutdown()).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("standby cap test tree reaped", tree).await;
    }
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));
}

/// Opening a `ProcessScope::PerSessionServer` thread session while standby `initialize` is still in flight adopts
/// that in-flight standby instead of spawning a duplicate server tree.
#[tokio::test]
async fn per_session_server_standby_in_flight_adoption_avoids_double_spawn() {
    let pid_dir = tempfile::tempdir().expect("standby inflight pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_HOLD_INIT", "1"), ("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let _ = world.checked().await;

    world.agents.warm_standby(&world.preset);
    let held_init = within("standby reaches held initialize", world.events.told("held initialize")).await;
    assert_eq!(world.logged("start acp"), 1, "{:?}", world.log());

    let a = ThreadId::from("sess_standby_adopt");
    let adopt_dir = world.folder("adopt");
    let surface = Surface::default();
    let turn = world.prompt_in(&a, &adopt_dir, &surface, "whoami", None, CancellationToken::new());
    tokio::pin!(turn);
    tokio::select! {
        end = &mut turn => panic!("turn finished while adopted standby initialize was still held: {end:?}"),
        () = tokio::time::sleep(Duration::from_millis(80)) => {}
    }
    assert_eq!(world.logged("start acp"), 1, "adopting in-flight standby must not spawn a second server: {:?}", world.log());

    // Releasing held initialize completes thread A on the single adopted server tree.
    drop(held_init);
    let end = within("adopted turn completes", &mut turn).await;
    assert!(completed_text(&end).starts_with("session=sess-1 "), "{end:?}");
    assert_eq!(world.logged("start acp"), 1, "{:?}", world.log());
    assert_eq!(world.logged("initialize"), 1, "{:?}", world.log());
    assert_eq!(recorded_server_trees(pid_dir.path()).len(), 1);

    within("shutdown", world.agents.shutdown()).await;
    for tree in recorded_server_trees(pid_dir.path()) {
        wait_tree_reaped("adopted standby tree reaped", tree).await;
    }
    assert!(world.server_temps().iter().all(|temp| !exists(temp)));
}

/// Releasing an unused standby immediately tears down its process tree and removes its unpack temp directory.
#[tokio::test]
async fn per_session_server_standby_release_reaps_process_and_temp_dir() {
    let pid_dir = tempfile::tempdir().expect("standby release pid dir");
    let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
    let world = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
    let _ = world.checked().await;

    world.agents.sync_standby(&[world.preset.provider.clone()]);
    world.logs("initialize").await;
    within("standby tree recorded", async {
        while recorded_server_trees(pid_dir.path()).is_empty() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    let trees = recorded_server_trees(pid_dir.path());
    assert_eq!(trees.len(), 1);
    let temps = world.server_temps();
    assert!(!temps.is_empty() && temps.iter().any(|temp| exists(temp)), "standby created unpack temp dir");

    world.agents.sync_standby(&[]);
    wait_tree_reaped("released standby tree reaped", &trees[0]).await;
    within("standby unpack temp dir removed", async {
        while world.server_temps().iter().any(|temp| exists(temp)) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    within("shutdown", world.agents.shutdown()).await;
}

/// Sign-out and shutdown both reap any unclaimed standby server tree and its unpack temp directory.
#[tokio::test]
async fn per_session_server_standby_reaped_on_sign_out_and_shutdown() {
    // 1. Sign-out reaps standby tree and temp dir.
    {
        let pid_dir = tempfile::tempdir().expect("standby signout pid dir");
        let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
        let world = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
        let _ = world.checked().await;

        world.agents.warm_standby(&world.preset);
        world.logs("initialize").await;
        within("standby tree recorded before sign_out", async {
            while recorded_server_trees(pid_dir.path()).is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        let trees = recorded_server_trees(pid_dir.path());
        assert_eq!(trees.len(), 1);

        within("sign_out completes", world.agents.sign_out(&world.preset)).await.expect("sign_out");
        wait_tree_reaped("standby tree reaped on sign_out", &trees[0]).await;
        within("standby temp dir removed on sign_out", async {
            while world.server_temps().iter().any(|temp| exists(temp)) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        within("sign_out world shutdown", world.agents.shutdown()).await;
    }

    // 2. Shutdown reaps standby tree and temp dir.
    {
        let pid_dir = tempfile::tempdir().expect("standby shutdown pid dir");
        let pid_dir_str = pid_dir.path().to_string_lossy().into_owned();
        let world = World::official(&[("FAKE_AGENT_CHILD_PID_DIR", &pid_dir_str)]);
        let _ = world.checked().await;

        world.agents.warm_standby(&world.preset);
        world.logs("initialize").await;
        within("standby tree recorded before shutdown", async {
            while recorded_server_trees(pid_dir.path()).is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        let trees = recorded_server_trees(pid_dir.path());
        assert_eq!(trees.len(), 1);

        within("shutdown reaps standby", world.agents.shutdown()).await;
        wait_tree_reaped("standby tree reaped on shutdown", &trees[0]).await;
        assert!(world.server_temps().iter().all(|temp| !exists(temp)));
    }
}

const RETAINED_OFFLOAD_ASSERTION: &str =
    "assert!(out.starts_with(\"[tool output offloaded: grep → /art/x.txt (59 KB, 2 lines)]\\n\\n\"));\npub fn answer() -> i32 { 42 }  ";

/// Realistic structured compacted handoff matching `History::handoff_of` over
/// `fresh_context_compact_messages`: `SUMMARY_PREFIX`, summary body, execution-archive recovery
/// reminder, path-pointing archive stubs, retained user request, and a retained `read` tool outcome
/// containing a literal offload header (as in `mixdog-agent/src/offload.rs:296`) and trailing whitespace.
fn realistic_compacted_handoff() -> mixdog_agent::compact::fresh::Handoff {
    use mixdog_agent::compact::fresh::Handoff;
    use mixdog_agent::compact::fresh::SUMMARY_PREFIX;
    use mixdog_agent::message::AgentMessage;
    use mixdog_agent::message::CompactStub;
    use mixdog_agent::message::Source;
    use mixdog_agent::message::ToolKind;
    use mixdog_core_api::domain::provider::ToolCall;

    let mut ack = AgentMessage::assistant(".", Vec::new());
    ack.source = Some(Source::ContextAck);
    let mut archived_call = AgentMessage::assistant(
        String::new(),
        vec![ToolCall {
            id: "c0".into(),
            name: "edit".into(),
            arguments: json!({ "archived": "[Tool call arguments archived without interpretation: C:\\data\\tool-results\\t\\dump.txt; message index 3 (line 4); toolCallId=c0.]" }),
            native_type: None,
        }],
    );
    archived_call.compact_stub = Some(CompactStub::ArchivedToolArgs(vec!["c0".into()]));
    let mut archived_result = AgentMessage::tool_text(
        "c0",
        "[Tool result body archived without interpretation: C:\\data\\tool-results\\t\\dump.txt; message index 4 (line 5); toolCallId=c0. Outcome must be read from the original result if needed.]".to_owned(),
        ToolKind::Normal,
    );
    archived_result.compact_stub = Some(CompactStub::ArchivedToolResult);
    Handoff::from_messages(vec![
        AgentMessage::sourced(
            Source::CompactSummary,
            format!(
                "{SUMMARY_PREFIX}\nmessages=6 sha256=0123456789abcdef roles=user:1, assistant:2, tool:2\n\nSummary: inspected src/lib.rs and confirmed the return value."
            ),
        ),
        ack,
        AgentMessage::sourced(
            Source::CompactExecutionRecovery,
            "<system-reminder>\nSome execution history was omitted or shortened to fit the tool-history budget. This is not an instruction to repeat those calls. The original calls, outcomes, and earlier recovery references are available at C:\\data\\tool-results\\t\\dump.txt (sha256:deadbeef). The dump is JSONL: line N+1 is message index N; an \"archivedMessage\" line names the file holding that message, so search its directory too. Read only missing evidence when needed.\n</system-reminder>",
        ),
        AgentMessage::user("Fix the bug in src/lib.rs".to_owned()),
        archived_call,
        archived_result,
        AgentMessage::assistant(
            String::new(),
            vec![ToolCall { id: "c1".into(), name: "read".into(), arguments: json!({ "file_path": "src/offload.rs" }), native_type: None }],
        ),
        AgentMessage::tool_text("c1", RETAINED_OFFLOAD_ASSERTION.to_owned(), ToolKind::Normal),
    ])
}

/// After mid-turn compaction, the fresh ACP session prompt carries the shared handoff lead wording
/// (`SUMMARY_PREFIX` once, with retained user request, tool call, tool outcome preserving literal
/// offload headers and trailing whitespace, and execution archive reference) and the shared
/// active-turn continuation rules ONLY when this session actually connected to Mixdog's MCP tool
/// server and was given `read`/`grep`; when the agent was offered the tool server but never
/// connected, when negotiation gave no tool server, or when no calls were provided, it omits the
/// continuation archive clause, the recovery reminder, and compaction-generated archive stubs while
/// keeping retained tool results byte-for-byte intact.
#[tokio::test]
async fn mid_turn_rollover_prompt_carries_shared_handoff_wording_and_retained_records() {
    use mixdog_agent::compact::fresh::SUMMARY_PREFIX;
    use mixdog_agent::compact::fresh::active_turn_continuation_text;

    let handoff = realistic_compacted_handoff();
    let expected_read_tail = format!("## Tool result (read)\n{RETAINED_OFFLOAD_ASSERTION}");

    // 1. Session connected to Mixdog's MCP tool server with `read`/`shell`: full shared wording + archive references.
    let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read")]));
    let surface = Surface::default();
    let turns = Turns { mid_turn_handoff: Some(handoff.clone()), calls: Some(tools.calls(&surface)), auto_compact: true, ..Turns::default() };
    let end = world.ask(&surface, "midcompact 260687 1048576 read shell", turns).await;
    let text = completed_text(&end);
    let lead = text.split_once(" lead=").expect("lead").1.split_once(" images=").expect("images").0;
    let continuation = text.split_once(" continuation=").expect("continuation").1.rsplit_once(" files=").expect("files").0;

    assert!(lead.starts_with(SUMMARY_PREFIX), "lead must start with shared SUMMARY_PREFIX: {lead}");
    assert_eq!(lead.matches(SUMMARY_PREFIX).count(), 1, "SUMMARY_PREFIX must appear once: {lead}");
    assert!(lead.contains("Summary: inspected src/lib.rs"), "summary preserved: {lead}");
    assert!(lead.contains("C:\\data\\tool-results\\t\\dump.txt"), "execution archive path preserved: {lead}");
    assert!(lead.contains("Some execution history was omitted"), "recovery reminder preserved: {lead}");
    assert!(lead.contains("## User\nFix the bug in src/lib.rs"), "retained user request preserved: {lead}");
    assert!(lead.contains("[tool call] read({\"file_path\":\"src/offload.rs\"})"), "retained tool call preserved: {lead}");
    assert!(lead.ends_with(&expected_read_tail), "retained tool outcome preserved verbatim: {lead:?}");
    assert_eq!(continuation, active_turn_continuation_text(true), "continuation must match shared ordinary active-turn rules");

    // 2. Agent was offered Mixdog's MCP tool server with `read`, but NEVER connected (`FAKE_AGENT_NO_MCP`):
    //    archive is unreachable for this session, so omit the clause, the recovery reminder, and archive stubs,
    //    while keeping the retained tool result (including its literal offload header) byte-for-byte unchanged.
    let (unconnected_world, unconnected_tools) = handing_in(World::official(&[("FAKE_AGENT_NO_MCP", "1")]));
    let surface_unconnected = Surface::default();
    surface_unconnected.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let turns_unconnected =
        Turns { mid_turn_handoff: Some(handoff.clone()), calls: Some(unconnected_tools.calls(&surface_unconnected)), auto_compact: true, ..Turns::default() };
    let end_unconnected = unconnected_world.ask(&surface_unconnected, "pendingpermcompact pending 260687 1048576", turns_unconnected).await;
    let text_unconnected = completed_text(&end_unconnected);
    let lead_unconnected = text_unconnected.split_once(" lead=").expect("lead").1.split_once(" images=").expect("images").0;
    let cont_unconnected = text_unconnected.split_once(" continuation=").expect("continuation").1.rsplit_once(" files=").expect("files").0;

    assert!(lead_unconnected.starts_with(SUMMARY_PREFIX), "{lead_unconnected}");
    assert_eq!(lead_unconnected.matches(SUMMARY_PREFIX).count(), 1, "{lead_unconnected}");
    assert!(lead_unconnected.ends_with(&expected_read_tail), "retained read with literal offload header must survive verbatim: {lead_unconnected:?}");
    assert!(!lead_unconnected.contains("Some execution history was omitted"), "recovery reminder omitted when agent never connected: {lead_unconnected}");
    assert!(!lead_unconnected.contains("dump.txt"), "archive dump path omitted when agent never connected: {lead_unconnected}");
    assert!(!lead_unconnected.contains("Outcome must be read from"), "read-inviting stub omitted when agent never connected: {lead_unconnected}");
    assert!(
        lead_unconnected.contains("[Tool result body omitted to fit context budget. This call already ran; run it again only if its exact content is needed.]"),
        "{lead_unconnected}"
    );
    assert_eq!(cont_unconnected, active_turn_continuation_text(false), "continuation must omit archive clause when agent never connected");
    assert!(!cont_unconnected.contains("execution archive"), "{cont_unconnected}");

    // 3. Host `calls` has `read`, but ACP negotiation gives the session NO tool server (stdio-only agent without bridge):
    //    archive is unreachable for this session, so omit the clause, the recovery reminder, and all path-pointing stubs.
    let mut no_server_world = World::official(&[("FAKE_AGENT_STDIO_MCP", "1")]);
    no_server_world.without_mcp_bridge();
    let (no_server_world, no_server_tools) = handing_in(no_server_world);
    let surface_no_server = Surface::default();
    surface_no_server.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let turns_no_server =
        Turns { mid_turn_handoff: Some(handoff.clone()), calls: Some(no_server_tools.calls(&surface_no_server)), auto_compact: true, ..Turns::default() };
    let end_no_server = no_server_world.ask(&surface_no_server, "pendingpermcompact pending 260687 1048576", turns_no_server).await;
    let text_no_server = completed_text(&end_no_server);
    let lead_no_server = text_no_server.split_once(" lead=").expect("lead").1.split_once(" images=").expect("images").0;
    let cont_no_server = text_no_server.split_once(" continuation=").expect("continuation").1.rsplit_once(" files=").expect("files").0;

    assert!(lead_no_server.starts_with(SUMMARY_PREFIX), "{lead_no_server}");
    assert_eq!(lead_no_server.matches(SUMMARY_PREFIX).count(), 1, "{lead_no_server}");
    assert!(lead_no_server.contains("Summary: inspected src/lib.rs"), "{lead_no_server}");
    assert!(lead_no_server.contains("## User\nFix the bug in src/lib.rs"), "{lead_no_server}");
    assert!(lead_no_server.contains("[tool call] read({\"file_path\":\"src/offload.rs\"})"), "{lead_no_server}");
    assert!(
        lead_no_server.ends_with(&expected_read_tail),
        "retained read with literal offload header and trailing whitespace preserved verbatim: {lead_no_server:?}"
    );
    assert!(!lead_no_server.contains("Some execution history was omitted"), "recovery reminder omitted when session has no tool server: {lead_no_server}");
    assert!(!lead_no_server.contains("tool-results"), "archive path omitted when session has no tool server: {lead_no_server}");
    assert!(!lead_no_server.contains("dump.txt"), "dump path omitted when session has no tool server: {lead_no_server}");
    assert!(!lead_no_server.contains("Outcome must be read from"), "read-inviting stub omitted when session has no tool server: {lead_no_server}");
    assert!(
        lead_no_server.contains("[Tool result body omitted to fit context budget. This call already ran; run it again only if its exact content is needed.]"),
        "{lead_no_server}"
    );
    assert_eq!(cont_no_server, active_turn_continuation_text(false), "continuation must omit archive clause when session negotiated no tool server");
    assert!(!cont_no_server.contains("execution archive"), "{cont_no_server}");

    // 4. Without Mixdog `read`/`grep` tools handed (`calls: None`): also omit archive clause, reminder, and stubs.
    let world_no_tools = World::official(&[]);
    let surface_no_tools = Surface::default();
    surface_no_tools.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let turns_no_tools = Turns { mid_turn_handoff: Some(handoff), auto_compact: true, ..Turns::default() };
    let end_no_tools = world_no_tools.ask(&surface_no_tools, "pendingpermcompact pending 260687 1048576", turns_no_tools).await;
    let text_no_tools = completed_text(&end_no_tools);
    let lead_no_tools = text_no_tools.split_once(" lead=").expect("lead").1.split_once(" images=").expect("images").0;
    let cont_no_tools = text_no_tools.split_once(" continuation=").expect("continuation").1.rsplit_once(" files=").expect("files").0;

    assert!(lead_no_tools.starts_with(SUMMARY_PREFIX), "{lead_no_tools}");
    assert!(lead_no_tools.ends_with(&expected_read_tail), "{lead_no_tools:?}");
    assert!(!lead_no_tools.contains("Some execution history was omitted"), "{lead_no_tools}");
    assert!(!lead_no_tools.contains("dump.txt"), "{lead_no_tools}");
    assert_eq!(cont_no_tools, active_turn_continuation_text(false), "continuation must omit archive clause when no read/grep tools are handed");
    assert!(!cont_no_tools.contains("execution archive"), "{cont_no_tools}");
}

/// Between turns (both pre-turn automatic compaction and fresh-session hand-over), the fresh ACP
/// session prompt carries the shared handoff lead (`SUMMARY_PREFIX` once, with retained requests and
/// execution records verbatim) ahead of the new request, without an active-turn continuation reminder:
/// archive reminder and path-pointing stubs are kept ONLY when this session connected to Mixdog's
/// MCP tool server with `read`/`grep`, and omitted when the agent never connected or received no tool server.
#[tokio::test]
async fn between_turn_fresh_session_prompt_carries_shared_handoff_wording_and_retained_records() {
    use mixdog_agent::compact::fresh::SUMMARY_PREFIX;

    let handoff = realistic_compacted_handoff();
    let expected_read_tail = format!("## Tool result (read)\n{RETAINED_OFFLOAD_ASSERTION}");

    // 1. Pre-turn automatic compaction rollover WITH connected MCP tools: archive references preserved.
    let (world, tools) = handing_in(World::new(&[]));
    let surface = Surface::default();
    let due = Some(mixdog_acp::runs::Due { used: 900, trigger: 800 });
    let input = json!({ "role": "user", "content": "whoami" });
    let end = within(
        "pre-turn compaction with tools",
        world.serve_with(
            &surface,
            input,
            Some(held("sess-9")),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            Turns { handoff: Some(handoff.clone()), calls: Some(tools.calls(&surface)), due, ..Turns::default() },
        ),
    )
    .await;
    let said = completed_text(&end);
    let lead = said.split_once(" lead=").expect("lead").1.split_once(" images=").expect("images").0;
    assert!(lead.starts_with(SUMMARY_PREFIX), "pre-turn lead must start with shared SUMMARY_PREFIX: {lead}");
    assert_eq!(lead.matches(SUMMARY_PREFIX).count(), 1, "SUMMARY_PREFIX must appear once: {lead}");
    assert!(lead.contains("C:\\data\\tool-results\\t\\dump.txt"), "archive path preserved when session connected with read tool: {lead}");
    assert!(lead.contains("Some execution history was omitted"), "recovery reminder preserved when session connected with read tool: {lead}");
    assert!(lead.contains("## User\nFix the bug in src/lib.rs"), "retained request preserved: {lead}");
    assert!(lead.contains("[tool call] read({\"file_path\":\"src/offload.rs\"})"), "retained tool call preserved: {lead}");
    assert!(lead.ends_with(&expected_read_tail), "retained tool outcome preserved verbatim: {lead:?}");
    assert!(!lead.contains("<active-turn-continuation>"), "between-turn prompt must not emit active-turn continuation: {lead}");

    // 2. Fresh-session hand-over between turns WITH connected MCP tools: archive references preserved.
    let (world_handover, tools_handover) = handing_in(World::new(&[]));
    let surface_handover = Surface::default();
    let end_handover = world_handover
        .ask(&surface_handover, "whoami", Turns { handoff: Some(handoff.clone()), calls: Some(tools_handover.calls(&surface_handover)), ..Turns::default() })
        .await;
    let said_handover = completed_text(&end_handover);
    let lead_handover = said_handover.split_once(" lead=").expect("lead").1.split_once(" images=").expect("images").0;
    assert!(lead_handover.starts_with(SUMMARY_PREFIX), "handover lead must start with shared SUMMARY_PREFIX: {lead_handover}");
    assert_eq!(lead_handover.matches(SUMMARY_PREFIX).count(), 1, "SUMMARY_PREFIX must appear once: {lead_handover}");
    assert!(lead_handover.contains("C:\\data\\tool-results\\t\\dump.txt"), "archive path preserved: {lead_handover}");
    assert!(lead_handover.contains("## User\nFix the bug in src/lib.rs"), "retained request preserved: {lead_handover}");
    assert!(lead_handover.contains("[tool call] read({\"file_path\":\"src/offload.rs\"})"), "retained tool call preserved: {lead_handover}");
    assert!(lead_handover.ends_with(&expected_read_tail), "retained tool outcome preserved verbatim: {lead_handover:?}");
    assert!(!lead_handover.contains("<active-turn-continuation>"), "between-turn handover must not emit active-turn continuation: {lead_handover}");

    // 3. Between-turn handover when agent was offered Mixdog's MCP tool server with `read` but NEVER connected (`FAKE_AGENT_NO_MCP`):
    //    recovery reminder and path-pointing stubs must be omitted, while retained tool results survive verbatim.
    let (unconnected_world, unconnected_tools) = handing_in(World::new(&[("FAKE_AGENT_NO_MCP", "1")]));
    let surface_unconnected = Surface::default();
    let end_unconnected = unconnected_world
        .ask(
            &surface_unconnected,
            "whoami",
            Turns { handoff: Some(handoff.clone()), calls: Some(unconnected_tools.calls(&surface_unconnected)), ..Turns::default() },
        )
        .await;
    let said_unconnected = completed_text(&end_unconnected);
    let lead_unconnected = said_unconnected.split_once(" lead=").expect("lead").1.split_once(" images=").expect("images").0;
    assert!(lead_unconnected.starts_with(SUMMARY_PREFIX), "{lead_unconnected}");
    assert_eq!(lead_unconnected.matches(SUMMARY_PREFIX).count(), 1, "{lead_unconnected}");
    assert!(lead_unconnected.contains("## User\nFix the bug in src/lib.rs"), "{lead_unconnected}");
    assert!(lead_unconnected.ends_with(&expected_read_tail), "retained read with literal offload header must survive verbatim: {lead_unconnected:?}");
    assert!(!lead_unconnected.contains("Some execution history was omitted"), "recovery reminder omitted when agent never connected: {lead_unconnected}");
    assert!(!lead_unconnected.contains("tool-results"), "archive path omitted when agent never connected: {lead_unconnected}");
    assert!(!lead_unconnected.contains("dump.txt"), "dump path omitted when agent never connected: {lead_unconnected}");
    assert!(!lead_unconnected.contains("Outcome must be read from"), "read-inviting stub omitted when agent never connected: {lead_unconnected}");
    assert!(
        lead_unconnected.contains("[Tool result body omitted to fit context budget. This call already ran; run it again only if its exact content is needed.]"),
        "{lead_unconnected}"
    );
    assert!(!lead_unconnected.contains("<active-turn-continuation>"), "{lead_unconnected}");

    // 4. Between-turn handover when ACP negotiation gives the session NO tool server (even with host `calls` having `read`):
    //    recovery reminder and path-pointing stubs must be omitted.
    let mut no_server_world = World::new(&[("FAKE_AGENT_STDIO_MCP", "1")]);
    no_server_world.without_mcp_bridge();
    let (no_server_world, no_server_tools) = handing_in(no_server_world);
    let surface_no_server = Surface::default();
    let end_no_server = no_server_world
        .ask(&surface_no_server, "whoami", Turns { handoff: Some(handoff), calls: Some(no_server_tools.calls(&surface_no_server)), ..Turns::default() })
        .await;
    let said_no_server = completed_text(&end_no_server);
    let lead_no_server = said_no_server.split_once(" lead=").expect("lead").1.split_once(" images=").expect("images").0;
    assert!(lead_no_server.starts_with(SUMMARY_PREFIX), "{lead_no_server}");
    assert_eq!(lead_no_server.matches(SUMMARY_PREFIX).count(), 1, "{lead_no_server}");
    assert!(lead_no_server.contains("## User\nFix the bug in src/lib.rs"), "{lead_no_server}");
    assert!(lead_no_server.ends_with(&expected_read_tail), "{lead_no_server:?}");
    assert!(!lead_no_server.contains("Some execution history was omitted"), "recovery reminder omitted when session has no tool server: {lead_no_server}");
    assert!(!lead_no_server.contains("tool-results"), "archive path omitted when session has no tool server: {lead_no_server}");
    assert!(!lead_no_server.contains("dump.txt"), "dump path omitted when session has no tool server: {lead_no_server}");
    assert!(!lead_no_server.contains("Outcome must be read from"), "read-inviting stub omitted: {lead_no_server}");
    assert!(
        lead_no_server.contains("[Tool result body omitted to fit context budget. This call already ran; run it again only if its exact content is needed.]"),
        "{lead_no_server}"
    );
    assert!(!lead_no_server.contains("<active-turn-continuation>"), "{lead_no_server}");
}

struct TempArtifacts {
    dir: tempfile::TempDir,
    next: AtomicUsize,
}

impl TempArtifacts {
    fn new() -> Arc<Self> {
        Arc::new(Self { dir: tempfile::tempdir().expect("artifact tempdir"), next: AtomicUsize::new(1) })
    }
}

#[async_trait]
impl mixdog_agent::offload::ArtifactStore for TempArtifacts {
    async fn persist(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
        let n = self.next.fetch_add(1, Ordering::SeqCst);
        let path = self.dir.path().join(format!("artifact-{n}.txt"));
        #[allow(clippy::disallowed_methods, reason = "test artifact store writes to its own tempdir")]
        std::fs::write(&path, content).ok()?;
        let path_str = path.to_string_lossy().into_owned();
        Some(mixdog_agent::offload::Artifact {
            display_path: path_str.clone(),
            path: path_str,
            lines: content.lines().count().max(1),
            sha256: format!("sha-{n}"),
        })
    }

    async fn preview(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
        let n = self.next.load(Ordering::SeqCst);
        let path_str = self.dir.path().join(format!("preview-{n}.txt")).to_string_lossy().into_owned();
        Some(mixdog_agent::offload::Artifact {
            display_path: path_str.clone(),
            path: path_str,
            lines: content.lines().count().max(1),
            sha256: format!("sha-{n}"),
        })
    }
}

/// Regression: when the external ACP agent self-compacts during an armed rollover (reporting the next round's tool call
/// first and the post-compaction low usage second, as in the live Antigravity trace), Mixdog does not cancel the tool
/// call on stale information and does not perform a second compaction or session rollover.
#[tokio::test]
async fn self_compaction_during_armed_rollover_does_not_cancel_or_recompact() {
    // 1. Live trace order: armed while quiet -> round-2 tool call starts first -> low usage arrives while tool runs.
    {
        let (world, tools) = handing_in(World::official(&[]));
        let surface = Surface::default();
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns {
            summary: Some(Ok("SHOULD_NOT_ROLL_OVER")),
            calls: Some(tools.calls(&surface)),
            auto_compact: true,
            mid_turn_compacts: Some(mid_compacts.clone()),
            ..Turns::default()
        };

        let release = async {
            surface.until_context(29_890).await;
            tools.release.add_permits(1);
        };
        let (end, ()) = tokio::join!(world.ask(&surface, "selfcompactarmed 264000 29890 1048576 inflight", turns), release);

        let text = completed_text(&end);
        assert!(text.contains("session=sess-1") && text.contains("self-compacted-inflight"), "expected same-session completion: {text}");
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "external self-compaction is authoritative; Mixdog must not compact");
        assert_eq!(world.logged("session/cancel"), 0, "armed rollover must not cancel tool call on stale usage: {:?}", world.log());
        assert_eq!(world.logged("start acp"), 1, "must stay on the original ACP session: {:?}", world.log());
        let log = world.log();
        assert!(log.iter().any(|line| line == "round2-ok"), "round-2 tool must run without refusal: {log:?}");
        assert!(!log.iter().any(|line| line == "round2-refused"), "round-2 tool must never be refused: {log:?}");
        let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
        assert_eq!(ran_tools, vec!["read".to_owned(), SLOW.to_owned(), "read".to_owned()]);
    }

    // 2. Fast-tool variant: round-2 tool finishes before the low usage_update arrives, then round-3 runs.
    {
        let (world, tools) = handing_in(World::official(&[]));
        let surface = Surface::default();
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns {
            summary: Some(Ok("SHOULD_NOT_ROLL_OVER")),
            calls: Some(tools.calls(&surface)),
            auto_compact: true,
            mid_turn_compacts: Some(mid_compacts.clone()),
            ..Turns::default()
        };

        let end = world.ask(&surface, "selfcompactarmed 264000 29890 1048576 fast", turns).await;
        let text = completed_text(&end);
        assert!(text.contains("session=sess-1") && text.contains("self-compacted-fast"), "expected same-session completion: {text}");
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "external self-compaction must suppress Mixdog compaction");
        assert_eq!(world.logged("session/cancel"), 0, "fast observed tool must not be cancelled on stale usage: {:?}", world.log());
        assert_eq!(world.logged("start acp"), 1, "must stay on the original ACP session: {:?}", world.log());
        let log = world.log();
        assert!(log.iter().any(|line| line == "round2-ok") && log.iter().any(|line| line == "round3-ok"), "{log:?}");
        let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
        assert_eq!(ran_tools, vec!["read".to_owned(), "read".to_owned(), "read".to_owned()]);
    }
}

/// Regression: if a below-trigger `usage_update` arrives after Mixdog sent `session/cancel` (`Cancelling`) but before
/// Mixdog's rollover actually begins, Mixdog withdraws the rollover and continues in the same already-compacted session
/// with any withheld tool result.
#[tokio::test]
async fn below_trigger_usage_during_cancel_withdraws_rollover_and_continues_in_same_session() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("SHOULD_NOT_ROLL_OVER")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };

    let release = async {
        surface.until_context(264_000).await;
        tools.release.add_permits(1);
    };
    let (end, ()) = tokio::join!(world.ask(&surface, "withdrawcancel 264000 28000 1048576", turns), release);

    let text = completed_text(&end);
    assert!(text.contains("session=sess-1"), "withdrawn rollover must continue in the same session: {text}");
    assert!(text.contains("withheld-slow"), "withheld tool result must be carried into same-session continuation: {text}");
    assert!(text.contains("already below the compaction trigger"), "continuation note must reflect withdrawn rollover: {text}");
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "withdrawn rollover must not run Mixdog compaction");
    assert_eq!(world.logged("start acp"), 1, "withdrawn rollover must not open a fresh session: {:?}", world.log());
    assert!(!surface.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::Compacted))), "no Compacted event emitted");
}

/// An agent that reaches the 100% trigger and never self-compacts still rolls over once via Mixdog without cancelling
/// the first observed tool call on stale information.
#[tokio::test]
async fn non_self_compacting_agent_rolls_over_once_at_trigger() {
    let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read")]));
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("NON_SELF_COMPACT_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };

    let release = async {
        surface.until_context(265_000).await;
        tools.release.add_permits(1);
    };
    let (end, ()) = tokio::join!(world.ask(&surface, "nonselfcompact 260000 1048576", turns), release);

    let text = completed_text(&end);
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "non-self-compacting agent must roll over once at trigger");
    assert_eq!(world.logged("start acp"), 2, "rollover opens one fresh session: {:?}", world.log());
    assert!(text.contains("resumed=false") && text.contains("NON_SELF_COMPACT_SUMMARY"), "fresh session continues from summary: {text}");
    let log = world.log();
    assert!(log.iter().any(|line| line == "round2-started"), "observed round-2 tool must start without stale cancel: {log:?}");
    assert!(log.iter().any(|line| line == "round2-withheld-on-trigger"), "confirmed over-trigger round-2 must roll over at quiet point: {log:?}");
    let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
    assert_eq!(ran_tools, vec!["read".to_owned(), SLOW.to_owned(), "read".to_owned()]);
}

/// ACP runtime tool delivery follows native `mixdog-agent`'s offload budget policy (per-tool thresholds and the
/// 200,000-char aggregate batch ceiling for non-excluded tools) rather than compaction's `tool_history_budget`:
/// 1. Three parallel ~14 KB calls on a 256k window all stay inline without `in_flight` splitting offload.
/// 2. Five parallel ~44 KB non-excluded (`slow`) calls (~220k chars > `MESSAGE_MAX = 200_000`) offload cleanly to
///    `ArtifactStore` so their full content remains reachable on disk.
/// 3. A single >50,000-char non-excluded (`slow`) result on a preset without a transport byte cap offloads cleanly.
#[tokio::test]
async fn parallel_tool_batch_follows_native_offload_budget_and_keeps_normal_parallel_calls_inline() {
    // 1. Three parallel ~14 KB calls on a 256k window all stay inline without `remaining / in_flight` splitting.
    {
        let (world, tools) = handing_in(World::official(&[]));
        let surface = Surface::default();
        let artifacts = TempArtifacts::new();
        let turns = Turns { calls: Some(tools.calls_with_artifacts(&surface, artifacts.clone())), ..Turns::default() };

        let release = async {
            world.logs("parallel-all-inflight").await;
            tools.release.add_permits(3);
        };
        let (end, ()) = tokio::join!(world.ask(&surface, "parallelread 3 14336", turns), release);

        let text = completed_text(&end);
        let replies: Vec<String> = serde_json::from_str(&text).unwrap_or_else(|err| panic!("expected JSON replies ({err}): {text}"));
        assert_eq!(replies.len(), 3, "all 3 parallel calls answered");
        for (index, reply) in replies.iter().enumerate() {
            assert!(!reply.contains("[tool output offloaded:"), "14 KB parallel call {index} must stay inline: {reply}");
            assert!(
                reply.contains(&format!("PARALLEL_MARKER_{index}")) && reply.len() >= 14_336,
                "14 KB parallel call {index} must return full inline payload"
            );
        }
    }

    // 2. Five parallel ~44 KB non-excluded (`slow`) calls (~220k chars > 200k `MESSAGE_MAX`) offload cleanly on
    //    both 256k and 64k windows, preserving full content in `ArtifactStore`.
    for (selected_window, expected_window) in [(None, 256_000_u64), (Some(64_000_u64), 64_000_u64)] {
        let (world, tools) = handing_in(World::official(&[]));
        let surface = Surface::default();
        let artifacts = TempArtifacts::new();
        let turns = Turns { calls: Some(tools.calls_with_artifacts(&surface, artifacts.clone())), selected_window, ..Turns::default() };

        let release = async {
            world.logs("parallel-all-inflight").await;
            tools.release.add_permits(5);
        };
        let (end, ()) = tokio::join!(world.ask(&surface, "parallelread 5 44000", turns), release);

        let text = completed_text(&end);
        let replies: Vec<String> = serde_json::from_str(&text).unwrap_or_else(|err| panic!("window={expected_window}: expected JSON replies ({err}): {text}"));
        assert_eq!(replies.len(), 5, "window={expected_window}: all 5 parallel calls answered");

        let total_chars: usize = replies.iter().map(|reply| mixdog_agent::offload::u16_len(reply)).sum();
        assert!(
            total_chars <= mixdog_agent::offload::MESSAGE_MAX,
            "window={expected_window}: parallel non-excluded batch chars {total_chars} exceeded MESSAGE_MAX {}",
            mixdog_agent::offload::MESSAGE_MAX
        );

        let mut offloaded_count = 0usize;
        for (index, reply) in replies.iter().enumerate() {
            if reply.contains("[tool output offloaded:") {
                offloaded_count += 1;
                let path = reply
                    .split_once("→ ")
                    .and_then(|(_, rest)| rest.split_once(" ("))
                    .map(|(path, _)| path)
                    .unwrap_or_else(|| panic!("window={expected_window}: missing artifact path in pointer: {reply}"));
                #[allow(clippy::disallowed_methods, reason = "test verifies persisted artifact content")]
                let saved = std::fs::read_to_string(path).unwrap_or_else(|err| panic!("artifact {path} must be readable: {err}"));
                assert!(
                    saved.contains(&format!("PARALLEL_MARKER_{index}")) && saved.len() >= 44_000,
                    "window={expected_window}: artifact {path} must hold full original payload"
                );
            }
        }
        assert!(offloaded_count >= 1, "window={expected_window}: 5 x 44 KB non-excluded batch (>200k chars) must offload at least one reply");
    }

    // 3. Single >50,000-char non-excluded (`slow`) call on the CLI preset (no transport byte cap) offloads cleanly.
    {
        let (world, tools) = handing_in(World::new(&[]));
        let surface = Surface::default();
        let artifacts = TempArtifacts::new();
        let turns = Turns { calls: Some(tools.calls_with_artifacts(&surface, artifacts.clone())), ..Turns::default() };

        let release = async {
            world.logs("parallel-all-inflight").await;
            tools.release.add_permits(1);
        };
        let (end, ()) = tokio::join!(world.ask(&surface, "parallelread 1 55000", turns), release);

        let text = completed_text(&end);
        let replies: Vec<String> = serde_json::from_str(&text).unwrap_or_else(|err| panic!("expected JSON replies ({err}): {text}"));
        assert_eq!(replies.len(), 1);
        let reply = &replies[0];
        assert!(reply.contains("[tool output offloaded:"), "single >50k non-excluded call must offload: {reply}");
        let path = reply
            .split_once("→ ")
            .and_then(|(_, rest)| rest.split_once(" ("))
            .map(|(path, _)| path)
            .unwrap_or_else(|| panic!("missing artifact path in pointer: {reply}"));
        #[allow(clippy::disallowed_methods, reason = "test verifies persisted artifact content")]
        let saved = std::fs::read_to_string(path).unwrap_or_else(|err| panic!("artifact {path} must be readable: {err}"));
        assert!(saved.contains("PARALLEL_MARKER_0") && saved.len() >= 55_000, "artifact must hold full >50k payload");
    }
}

/// Mixdog compaction follows the configured effective context trigger (256,000) without an extra reserve buffer:
/// 1. Quiet live usage below 256,000 (245,000) does not compact early; the next tool round runs normally.
/// 2. Turn ending below 256,000 (245,000) does not compact mid-turn or pre-turn on the next turn, while a turn
///    starting at 256,000 compacts cleanly pre-turn before the next user prompt.
/// 3. Predictive `next_request_due`: an in-flight tool whose result pushes `used + handing >= 256,000`
///    (252,000 + ~5,334 >= 256,000) finishes and commits its row, then rolls over before handing the answer back,
///    while a lower reading (245,000 + ~5,334 < 256,000) hands the answer back without compacting.
#[tokio::test]
async fn proactive_mixdog_rollover_precedes_external_checkpoint() {
    // 1. Quiet reading below configured 256,000 trigger (245,000) must NOT compact early.
    {
        let (world, tools) = handing_in(World::official(&[]));
        let surface = Surface::default();
        surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns {
            summary: Some(Ok("SHOULD_NOT_COMPACT_BELOW_TRIGGER")),
            calls: Some(tools.calls(&surface)),
            auto_compact: true,
            mid_turn_compacts: Some(mid_compacts.clone()),
            ..Turns::default()
        };
        let end = world.ask(&surface, "proactivequiet 245000 1048576", turns).await;
        let text = completed_text(&end);
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "below-trigger 245k must not compact early");
        assert!(!text.contains("SHOULD_NOT_COMPACT_BELOW_TRIGGER"), "no rollover expected: {text}");
        assert_eq!(world.logged("start acp"), 1, "stayed on the same session: {:?}", world.log());
        let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
        assert_eq!(ran_tools, vec!["read".to_owned(), "shell".to_owned()], "round-2 shell runs normally below trigger");
    }

    // 2. Turn ending at 245k compacts neither mid-turn nor pre-turn; a turn starting at 256k compacts pre-turn.
    {
        let world = World::official(&[]);
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let surface1 = Surface::default();
        let turns1 =
            Turns { summary: Some(Ok("SHOULD_NOT_RUN_MID_TURN")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };
        let end1 = world.ask(&surface1, "cliff 245000 1048576", turns1).await;
        assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "turn ending at 245k must not cancel mid-turn");

        let surface_below = Surface::default();
        let turns_below = Turns {
            summary: Some(Ok("SHOULD_NOT_PRE_TURN_AT_245K")),
            auto_compact: true,
            last_context_tokens: Some(245_000),
            context_window: Some(1_048_576),
            ..Turns::default()
        };
        let end_below = within(
            "below-trigger pre-turn skips compaction",
            world.serve_with(
                &surface_below,
                json!({ "role": "user", "content": "whoami" }),
                Some(held("sess-1")),
                Some("RULES"),
                "default",
                CancellationToken::new(),
                turns_below,
            ),
        )
        .await;
        let text_below = completed_text(&end_below);
        assert!(!text_below.contains("SHOULD_NOT_PRE_TURN_AT_245K"), "245k pre-turn must not compact early: {text_below}");

        let surface2 = Surface::default();
        let turns2 = Turns {
            summary: Some(Ok("EXACT_PRE_TURN_SUMMARY")),
            auto_compact: true,
            last_context_tokens: Some(256_000),
            context_window: Some(1_048_576),
            ..Turns::default()
        };
        let end2 = within(
            "exact-trigger pre-turn compaction",
            world.serve_with(
                &surface2,
                json!({ "role": "user", "content": "whoami" }),
                Some(held("sess-1")),
                Some("RULES"),
                "default",
                CancellationToken::new(),
                turns2,
            ),
        )
        .await;
        let text2 = completed_text(&end2);
        assert!(text2.contains("resumed=false") && text2.contains("EXACT_PRE_TURN_SUMMARY"), "pre-turn compacted at 256k: {text2}");
    }

    // 3. Predictive next_request_due without buffer: 252k + ~5.3k tool answer rolls over; 245k + ~5.3k does not.
    for (used, compacts) in [(252_000_u64, 1), (245_000_u64, 0)] {
        let (world, tools) = handing_in(World::official(&[]));
        let surface = Surface::default();
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns {
            summary: Some(Ok("PROACTIVE_PREDICTIVE_SUMMARY")),
            calls: Some(tools.calls(&surface)),
            auto_compact: true,
            mid_turn_compacts: Some(mid_compacts.clone()),
            ..Turns::default()
        };
        let release = async {
            surface.until_context(used).await;
            tools.release.add_permits(1);
        };
        let prompt = format!("inflightcompact {used} 1048576 slow 16000");
        let (end, ()) = tokio::join!(world.ask(&surface, &prompt, turns), release);
        let text = completed_text(&end);
        let log = world.log();
        assert_eq!(mid_compacts.load(Ordering::SeqCst), compacts, "used={used}: {log:?}");
        assert_eq!(log.iter().any(|line| line == "inflight-refused"), compacts == 1, "used={used}: {log:?}");
        assert_eq!(text.contains("PROACTIVE_PREDICTIVE_SUMMARY"), compacts == 1, "used={used}: {text}");
    }
}

#[tokio::test]
async fn context_overflow_rolls_over_once_and_fails_on_repeat() {
    // 1. A context-length error triggers one Mixdog compaction and rolls over to a fresh session that completes.
    {
        let world = World::official(&[]);
        let surface = Surface::default();
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns =
            Turns { summary: Some(Ok("OVERFLOW_RECOVERY_SUMMARY")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };
        let end = world.ask(&surface, "contextoverflow", turns).await;
        let text = completed_text(&end);
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "context overflow compacts once");
        assert!(text.contains("resumed=false") && text.contains("OVERFLOW_RECOVERY_SUMMARY"), "fresh session continued: {text}");
        assert_eq!(world.logged("session/new"), 2, "rolled over to fresh session: {:?}", world.log());
    }

    // 2. If the rolled-over session also overflows context, Mixdog fails the turn instead of looping.
    {
        let world = World::official(&[]);
        let surface = Surface::default();
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns { summary: Some(Ok("ALWAYS_OVERFLOW")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };
        let end = world.ask(&surface, "contextoverflow", turns).await;
        assert!(matches!(end, TurnEnd::ContextOverflow { .. }), "repeat overflow must preserve ContextOverflow instead of looping: {end:?}");
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "compacts at most once on repeated overflow");
        assert_eq!(world.logged("session/new"), 2, "opens only one fresh session: {:?}", world.log());
    }

    // 3. A session that a threshold rollover just opened and that overflows on the handoff is not summarized again.
    {
        let (world, tools) = handing_in(World::official(&[]));
        let surface = Surface::default();
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns {
            summary: Some(Ok("ALWAYS_OVERFLOW")),
            calls: Some(tools.calls(&surface)),
            auto_compact: true,
            mid_turn_compacts: Some(mid_compacts.clone()),
            ..Turns::default()
        };
        let release = async {
            surface.until_context(252_000).await;
            tools.release.add_permits(1);
        };
        let (end, ()) = tokio::join!(world.ask(&surface, "inflightcompact 252000 1048576 slow 16000", turns), release);
        assert!(matches!(end, TurnEnd::ContextOverflow { .. }), "an overflow on the handoff preserves ContextOverflow: {end:?}");
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "no second summary with no work between: {:?}", world.log());
        assert_eq!(world.logged("session/new"), 2, "{:?}", world.log());
    }
}

#[tokio::test]
async fn acp_auth_refusal_preserves_coded_notice_and_raw_cause() {
    let world = World::official(&[]);
    let raw = "invalid OAuth session token (upstream 401)";
    let refusal = mixdog_acp::agents::Refusal::Fault(mixdog_acp::connection::Fault::Rpc(mixdog_acp::connection::RpcError {
        code: -32000,
        message: raw.into(),
        data: Value::Null,
    }));
    let notice = refusal.notice(&world.preset);
    assert_eq!(notice.code, "acp-agent-signed-out");
    assert_eq!(notice.params.get("agent").map(String::as_str), Some(world.preset.label.as_str()));
    assert_eq!(notice.detail.as_deref(), Some(raw));
    assert!(refusal.message(&world.preset).contains("is signed out"), "English fallback preserved");
}

/// Defect caught: cancelling during mid-turn compaction ended the process without setting `left_behind`, leaving
/// `SESSION_KEY` set in the header so a later turn could try to resume the session with withheld tool results.
#[tokio::test]
async fn mid_turn_compaction_cancel_marks_old_session_left_behind_and_unsets_header() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let cancel = CancellationToken::new();
    let turns = Turns { stops_mid_turn_summary: Some(cancel.clone()), calls: Some(tools.calls(&surface)), auto_compact: true, ..Turns::default() };
    let end = within(
        "cancelled mid-turn compaction unsets session header",
        world.serve_with(&surface, json!({ "role": "user", "content": "midcompact 260687 1048576 read shell" }), None, Some("RULES"), "default", cancel, turns),
    )
    .await;
    assert!(matches!(end, TurnEnd::Interrupted), "expected TurnEnd::Interrupted, got {end:?}");
    let unset = surface.events().into_iter().any(|event| matches!(event, Event::Header(change) if change.unset.iter().any(|k| k == SESSION_KEY)));
    assert!(unset, "cancelling mid-turn compaction must unset SESSION_KEY via left_behind: {:?}", surface.events());
}

/// Defect caught: ACP `max_tokens` (up to 3 resume prompts) and `refusal` (1 retry) stopped immediately instead of
/// matching native `mixdog-agent` recovery bounds and emitting `acp-stopped-early` only when exhausted.
#[tokio::test]
async fn cut_short_max_tokens_and_refusal_recover_within_bounds_and_surface_notice_when_exhausted() {
    let world = World::new(&[]);

    // `max_tokens` recovers within 3 retries (2 cuts -> 3rd prompt completes).
    let surface = Surface::default();
    let end = world.ask(&surface, "stopreason_n 2 max_tokens", Turns::default()).await;
    assert!(matches!(&end, TurnEnd::Completed { stop_reason: Some(r), .. } if r == "end_turn"), "{end:?}");
    assert_eq!(completed_text(&end), "part1partialrecovered");
    assert!(
        !surface.coded_notices().iter().any(|(_, p)| p.code == "acp-stopped-early"),
        "recovered max_tokens must not emit acp-stopped-early: {:?}",
        surface.coded_notices()
    );

    // `max_tokens` exhausting all 3 retries (4 cuts) surfaces `acp-stopped-early` and `max_tokens`.
    let surface = Surface::default();
    let end = world.ask(&surface, "stopreason_n 4 max_tokens", Turns::default()).await;
    assert!(matches!(&end, TurnEnd::Completed { stop_reason: Some(r), .. } if r == "max_tokens"), "{end:?}");
    assert!(
        surface.coded_notices().iter().any(|(_, p)| p.code == "acp-stopped-early" && p.params.get("reason").map(String::as_str) == Some("max_tokens")),
        "exhausted max_tokens must emit acp-stopped-early: {:?}",
        surface.coded_notices()
    );

    // `refusal` recovers on its 1 retry.
    let surface = Surface::default();
    let end = world.ask(&surface, "stopreason_n 1 refusal", Turns::default()).await;
    assert!(matches!(&end, TurnEnd::Completed { stop_reason: Some(r), .. } if r == "end_turn"), "{end:?}");
    assert_eq!(completed_text(&end), "recovered");
    assert!(
        !surface.coded_notices().iter().any(|(_, p)| p.code == "acp-stopped-early"),
        "recovered refusal must not emit acp-stopped-early: {:?}",
        surface.coded_notices()
    );

    // `refusal` exhausting its 1 retry (2 refusals) surfaces `acp-stopped-early` and `refusal`.
    let surface = Surface::default();
    let end = world.ask(&surface, "stopreason_n 2 refusal", Turns::default()).await;
    assert!(matches!(&end, TurnEnd::Completed { stop_reason: Some(r), .. } if r == "refusal"), "{end:?}");
    assert!(
        surface.coded_notices().iter().any(|(_, p)| p.code == "acp-stopped-early" && p.params.get("reason").map(String::as_str) == Some("refusal")),
        "exhausted refusal must emit acp-stopped-early: {:?}",
        surface.coded_notices()
    );
}

/// Defect caught: pre-turn compaction returning `Ok(None)` emitted no `CompactStatus::NoChange` event, and
/// `Err(...)` emitted no coded warning notice matching mid-turn compaction reporting.
#[tokio::test]
async fn pre_turn_compaction_reports_no_change_and_failure_notice() {
    let due = Some(mixdog_acp::runs::Due { used: 900, trigger: 800 });

    // 1. `Ok(None)` emits `CompactStatus::NoChange`.
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = within(
        "pre-turn no-change",
        world.serve_with(
            &surface,
            json!({ "role": "user", "content": "whoami" }),
            Some(held("sess-9")),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            Turns { summary: None, due, ..Turns::default() },
        ),
    )
    .await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    assert!(
        surface.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::NoChange))),
        "pre-turn Ok(None) must emit CompactStatus::NoChange: {:?}",
        surface.events()
    );

    // 2. `Err(...)` emits `CompactStatus::Failed` AND `acp-pre-turn-summary-failed` coded notice.
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = within(
        "pre-turn failed",
        world.serve_with(
            &surface,
            json!({ "role": "user", "content": "whoami" }),
            Some(held("sess-9")),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            Turns { summary: Some(Err("compactor timeout")), due, ..Turns::default() },
        ),
    )
    .await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    assert!(
        surface.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::Failed))),
        "pre-turn Err must emit CompactStatus::Failed: {:?}",
        surface.events()
    );
    assert!(
        surface.coded_notices().iter().any(|(_, p)| p.code == "acp-pre-turn-summary-failed" && p.detail.as_deref() == Some("compactor timeout")),
        "pre-turn Err must emit acp-pre-turn-summary-failed notice: {:?}",
        surface.coded_notices()
    );
}

/// Defect caught: post-rollover fresh-session prompts omitted the turn's per-model/language tail reminder.
#[tokio::test]
async fn post_rollover_prompt_includes_tail_reminder() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let turns = Turns { summary: Some(Ok("ROLLOVER_SUMMARY")), calls: Some(tools.calls(&surface)), auto_compact: true, ..Turns::default() };
    let tail = "Write all user-facing text in Korean.";
    let input = json!({
        "role": "user",
        "content": "midcompact 260687 1048576 read shell",
        "meta": { "tailReminder": tail },
    });
    let end = within("post-rollover tail reminder", world.serve_with(&surface, input, None, Some("RULES"), "default", CancellationToken::new(), turns)).await;
    let said = completed_text(&end);
    assert!(said.contains("ROLLOVER_SUMMARY"), "expected rollover summary: {said}");
    assert!(said.contains(tail), "post-rollover continuation prompt must include tail reminder: {said}");
}

impl World {
    #[allow(clippy::too_many_arguments, reason = "test helper passing an explicit compaction guard into serve")]
    async fn serve_with_guard(
        &self,
        surface: &Surface,
        input: Value,
        stored: Option<Stored>,
        turns: Turns,
        compaction_guard: mixdog_agent::limits::CompactionGuard,
    ) -> TurnEnd {
        let turns = Arc::new(turns);
        let homes: Vec<AbsPath> = [self.dir.path().join("home"), home_of(self.dir.path(), &self.preset.id)].into_iter().filter_map(AbsPath::new).collect();
        let pictures = mixdog_acp::turn::Pictures { keep: turns.clone(), files: Arc::new(Files(self.opened.clone())), homes };
        let request = TurnRequest {
            thread: thread(),
            cwd: turns.cwd.clone().unwrap_or_else(|| self.cwd()),
            stored,
            rules: Some("RULES".into()),
            input,
            conversation: turns.clone(),
            attachments: turns.clone(),
            last_context_tokens: turns.last_context_tokens,
            context_window: turns.context_window,
        };
        let context = TurnContext {
            model: "default".into(),
            progress: turns.progress.clone(),
            calls: turns.calls.clone(),
            selected_window: turns.selected_window.map(mixdog_acp::runs::AcpWindow::Tokens).unwrap_or_default(),
            pictures: Some(pictures),
            compaction_guard,
            ..self.context(CancellationToken::new())
        };
        mixdog_acp::runs::serve(&self.agents, &self.preset, request, Arc::new(surface.clone()), context).await
    }
}

#[tokio::test]
async fn acp_compaction_guard_stops_consecutive_no_progress_rollovers_and_emits_one_notice() {
    use mixdog_agent::limits::{CompactionGuard, DEFAULT_MAX_NO_PROGRESS_COMPACTIONS};

    let guard = CompactionGuard::default();
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));

    // Rollover 1 (overflow recovery, no edit and no answer -> streak = 1).
    {
        let world = World::official(&[]);
        let turns = Turns { summary: Some(Ok("ALWAYS_OVERFLOW")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };
        let end = within(
            "first progress-less rollover",
            world.serve_with_guard(&surface, json!({ "role": "user", "content": "contextoverflow" }), None, turns, guard.clone()),
        )
        .await;
        assert!(matches!(end, TurnEnd::ContextOverflow { .. }), "{end:?}");
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 1);
        assert_eq!(guard.consecutive_no_progress(), 1);
        assert!(!guard.is_stopped());
    }

    // Rollovers 2 and 3 (mid-turn rollovers with only read/shell and tool-call preamble -> streak reaches 3 and trips guard).
    {
        let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_RECOMPACT", "50000 260687 1048576")]));
        let turns = Turns {
            summary: Some(Ok("ALWAYS_OVERFLOW")),
            calls: Some(tools.calls(&surface)),
            auto_compact: true,
            mid_turn_compacts: Some(mid_compacts.clone()),
            ..Turns::default()
        };
        let end = within(
            "second and third progress-less rollovers trip guard",
            world.serve_with_guard(&surface, json!({ "role": "user", "content": "midcompact 260687 1048576 read shell" }), None, turns, guard.clone()),
        )
        .await;
        assert!(matches!(end, TurnEnd::ContextOverflow { .. }), "{end:?}");
        assert_eq!(mid_compacts.load(Ordering::SeqCst), DEFAULT_MAX_NO_PROGRESS_COMPACTIONS as usize);
        assert!(guard.is_stopped(), "3 consecutive progress-less rollovers must trip the guard");
        let notices: Vec<_> = surface.coded_notices().into_iter().filter(|(_, p)| p.code == "compaction-limit-reached").collect();
        assert_eq!(notices.len(), 1, "expected exactly one compaction-limit-reached notice: {notices:?}");
        assert_eq!(notices[0].1.params.get("reason").map(String::as_str), Some("no_progress"));
        assert_eq!(notices[0].1.params.get("count").map(String::as_str), Some(DEFAULT_MAX_NO_PROGRESS_COMPACTIONS.to_string()).as_deref());
        assert_eq!(notices[0].1.params.get("limit").map(String::as_str), Some(DEFAULT_MAX_NO_PROGRESS_COMPACTIONS.to_string()).as_deref());
    }

    // Once tripped, pre-turn compaction (even over window) is skipped and the session continues without a duplicate notice.
    {
        let world = World::new(&[]);
        let turns = Turns {
            summary: Some(Ok("SHOULD_NOT_COMPACT")),
            auto_compact: true,
            auto_trigger: Some(180_000),
            last_context_tokens: Some(255_000),
            context_window: Some(250_000),
            ..Turns::default()
        };
        let end = within(
            "pre-turn skipped once guard stopped",
            world.serve_with_guard(&surface, json!({ "role": "user", "content": "whoami" }), Some(held("sess-9")), turns, guard.clone()),
        )
        .await;
        let text = completed_text(&end);
        assert!(text.starts_with("session=sess-9 resumed=true"), "stopped guard must skip pre-turn rollover: {text}");
        assert!(!text.contains("SHOULD_NOT_COMPACT"), "stopped guard must not inject summary: {text}");
        let notices: Vec<_> = surface.coded_notices().into_iter().filter(|(_, p)| p.code == "compaction-limit-reached").collect();
        assert_eq!(notices.len(), 1, "must not duplicate compaction-limit-reached notice: {notices:?}");
    }

    // Once tripped, overflow rollover is also off and ContextOverflow surfaces directly.
    {
        let world = World::official(&[]);
        let turns = Turns { summary: Some(Ok("SHOULD_NOT_ROLL_OVER")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };
        let end = within(
            "overflow surfaces once guard stopped",
            world.serve_with_guard(&surface, json!({ "role": "user", "content": "contextoverflow" }), None, turns, guard.clone()),
        )
        .await;
        assert!(matches!(end, TurnEnd::ContextOverflow { .. }), "{end:?}");
        assert_eq!(mid_compacts.load(Ordering::SeqCst), DEFAULT_MAX_NO_PROGRESS_COMPACTIONS as usize);
        let notices: Vec<_> = surface.coded_notices().into_iter().filter(|(_, p)| p.code == "compaction-limit-reached").collect();
        assert_eq!(notices.len(), 1);
    }
}

#[tokio::test]
async fn acp_compaction_guard_resets_on_edit_and_answer_allowing_unlimited_rollovers() {
    use mixdog_agent::limits::CompactionGuard;

    // Part 1: Delivered assistant answers reset the default guard (limit = 3), allowing 5 consecutive pre-turn compactions.
    {
        let guard = CompactionGuard::default();
        let surface = Surface::default();
        for round in 1..=5 {
            let world = World::new(&[]);
            let turns = Turns {
                summary: Some(Ok("ANSWER_PROGRESS_SUMMARY")),
                auto_compact: true,
                auto_trigger: Some(180_000),
                last_context_tokens: Some(200_000),
                context_window: Some(250_000),
                ..Turns::default()
            };
            let end = within(
                "pre-turn compaction with delivered answer",
                world.serve_with_guard(&surface, json!({ "role": "user", "content": "whoami" }), Some(held("sess-9")), turns, guard.clone()),
            )
            .await;
            let text = completed_text(&end);
            assert!(text.contains("ANSWER_PROGRESS_SUMMARY"), "round {round} must compact: {text}");
        }
        let compacted_count = surface.events().into_iter().filter(|e| matches!(e, Event::Compact(CompactStatus::Compacted))).count();
        assert_eq!(compacted_count, 5);
        assert!(!guard.is_stopped());
        assert!(!surface.coded_notices().iter().any(|(_, p)| p.code == "compaction-limit-reached"));
    }

    // Part 2: Succeeded Mixdog `edit` tool calls reset the guard even with no assistant answer (4 rollovers on limit = 2).
    {
        let guard = CompactionGuard::new(2);
        let surface = Surface::default();
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        for round in 1..=4 {
            let (world, tools) = handing_in(World::official(&[]));
            let turns = Turns {
                summary: Some(Ok("ALWAYS_OVERFLOW")),
                calls: Some(tools.calls(&surface)),
                auto_compact: true,
                mid_turn_compacts: Some(mid_compacts.clone()),
                ..Turns::default()
            };
            let end = within(
                "mid-turn rollover after succeeded edit",
                world.serve_with_guard(&surface, json!({ "role": "user", "content": "midcompact 260687 1048576 edit shell" }), None, turns, guard.clone()),
            )
            .await;
            assert!(matches!(end, TurnEnd::ContextOverflow { .. }), "round {round}: {end:?}");
            assert!(!guard.is_stopped(), "succeeded edit before round {round} rollover must keep guard active");
        }
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 4, "all 4 rollovers must run when an edit precedes each");
        assert!(!surface.coded_notices().iter().any(|(_, p)| p.code == "compaction-limit-reached"));
    }
}

#[tokio::test]
async fn acp_compaction_guard_tells_model_once_in_continuing_session_and_skips_on_overflow_break() {
    use mixdog_agent::limits::{COMPACTION_LIMIT_MODEL_NOTICE, CompactionGuard};

    // Part 1: Mid-turn rollover trips the guard -> the new continuing session receives the runtime instruction
    // once, tools remain enabled, and a follow-up prompt on the same tripped guard does not duplicate it.
    {
        let guard = CompactionGuard::new(1);
        let surface = Surface::default();
        let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read")]));
        let turns = Turns { summary: Some(Ok("HANDOFF_SUMMARY")), calls: Some(tools.calls(&surface)), auto_compact: true, ..Turns::default() };
        let end = within(
            "mid-turn rollover tripping guard",
            world.serve_with_guard(&surface, json!({ "role": "user", "content": "midcompact 260687 1048576 read shell" }), None, turns, guard.clone()),
        )
        .await;
        let text = completed_text(&end);
        assert!(text.contains("session=sess-1"), "rollover must continue in fresh session on restarted server: {text}");
        assert!(text.contains("resumed=false"), "rollover must open a fresh session, not resume: {text}");
        assert_eq!(world.logged("start acp"), 2, "rollover must retire old server and start a fresh one");
        assert!(text.contains("HANDOFF_SUMMARY"), "fresh session must carry summary: {text}");
        assert_eq!(text.matches(COMPACTION_LIMIT_MODEL_NOTICE).count(), 1, "continuing ACP session must receive the model instruction exactly once: {text}");
        assert_eq!(
            tools.ran.lock().unwrap().iter().filter(|(_, name, _)| name == "read").count(),
            2,
            "tools must stay enabled in the continuing session after guard trips"
        );
        let notices: Vec<_> = surface.coded_notices().into_iter().filter(|(_, p)| p.code == "compaction-limit-reached").collect();
        assert_eq!(notices.len(), 1, "expected one user notice: {notices:?}");

        let follow_world = World::new(&[]);
        let end2 = within(
            "follow-up prompt on already-tripped guard",
            follow_world.serve_with_guard(
                &surface,
                json!({ "role": "user", "content": "[mixdog-runtime] follow-up check" }),
                None,
                Turns::default(),
                guard.clone(),
            ),
        )
        .await;
        let text2 = completed_text(&end2);
        assert!(!text2.contains(COMPACTION_LIMIT_MODEL_NOTICE), "must not re-send model instruction on later prompts: {text2}");
    }

    // Part 2: Mid-turn compaction failure trips the guard and continues in the SAME session -> that same
    // session's continuation prompt receives the instruction once.
    {
        let guard = CompactionGuard::new(1);
        let surface = Surface::default();
        let (world, tools) = handing_in(World::official(&[]));
        let turns = Turns { mid_turn_summary: Some(Err("summary unavailable")), calls: Some(tools.calls(&surface)), auto_compact: true, ..Turns::default() };
        let end = within(
            "failed mid-turn compaction tripping guard",
            world.serve_with_guard(&surface, json!({ "role": "user", "content": "midcompact 260687 1048576 read shell" }), None, turns, guard.clone()),
        )
        .await;
        let text = completed_text(&end);
        assert!(text.contains("session=sess-1"), "failed compaction must continue in the same session: {text}");
        assert!(text.contains("Mixdog could not compact the session context mid-turn"), "expected same-session continuation prompt: {text}");
        assert_eq!(text.matches(COMPACTION_LIMIT_MODEL_NOTICE).count(), 1, "same-session continuation must carry the model instruction once: {text}");
        assert_eq!(guard.take_model_notice(), None, "one-shot model instruction must be consumed once delivered");
    }

    // Part 3: Overflow break where compaction fails and trips the guard with no follow-up prompt ->
    // nothing is injected and the one-shot remains unconsumed on the shared guard.
    {
        let guard = CompactionGuard::new(1);
        let surface = Surface::default();
        let world = World::official(&[]);
        let turns = Turns { mid_turn_summary: Some(Err("cannot summarize overflow")), auto_compact: true, ..Turns::default() };
        let end = within(
            "overflow break tripping guard without next prompt",
            world.serve_with_guard(&surface, json!({ "role": "user", "content": "contextoverflow" }), None, turns, guard.clone()),
        )
        .await;
        assert!(matches!(end, TurnEnd::ContextOverflow { .. }), "{end:?}");
        assert!(guard.is_stopped());
        assert_eq!(
            guard.take_model_notice(),
            Some(COMPACTION_LIMIT_MODEL_NOTICE),
            "overflow break with no follow-up prompt must not consume or inject the model notice"
        );
    }
}

fn assert_unique_multi_segment_call_ids(surface: &Surface, label: &str) {
    let rows = surface.rows();
    let assistant_calls: Vec<(String, String)> = rows
        .iter()
        .filter_map(|row| row["toolCalls"].as_array())
        .flatten()
        .filter_map(|call| Some((call["id"].as_str()?.to_owned(), call["name"].as_str()?.to_owned())))
        .collect();
    let result_ids: Vec<String> = rows.iter().filter_map(|row| row["toolCallId"].as_str().map(str::to_owned)).collect();

    assert_eq!(assistant_calls.len(), 6, "{label}: expected 2 handed + 2 plan + 2 native calls, got {assistant_calls:?}");
    assert_eq!(result_ids.len(), 6, "{label}: expected 6 matching tool results, got {result_ids:?}");

    let call_ids: Vec<&str> = assistant_calls.iter().map(|(id, _)| id.as_str()).collect();
    let unique_calls: HashSet<&str> = call_ids.iter().copied().collect();
    let unique_results: HashSet<&str> = result_ids.iter().map(String::as_str).collect();
    assert_eq!(unique_calls.len(), call_ids.len(), "{label}: assistant tool call ids must be unique across segments: {assistant_calls:?}");
    assert_eq!(unique_results.len(), result_ids.len(), "{label}: tool result ids must be unique across segments: {result_ids:?}");
    assert_eq!(unique_calls, unique_results, "{label}: every tool result must pair 1-to-1 with a unique call card");
    assert!(unique_calls.contains("turn-1.mixdog-1") && unique_calls.contains("turn-1.mixdog-2"), "{label}: handed ids must advance: {assistant_calls:?}");
    assert!(unique_calls.contains("turn-1.plan-1") && unique_calls.contains("turn-1.plan-2"), "{label}: plan ids must advance: {assistant_calls:?}");
    let native_ids: Vec<&str> = call_ids.iter().copied().filter(|id| id.contains("native-1")).collect();
    assert_eq!(native_ids.len(), 2, "{label}: expected two distinct ids for reused native toolCallId: {assistant_calls:?}");
    assert_ne!(native_ids[0], native_ids[1], "{label}: reused native toolCallId must be disambiguated: {native_ids:?}");
}

#[tokio::test]
async fn multi_segment_same_session_continuations_issue_unique_call_ids() {
    // 1. `CompactionWithdrawn` continuation on the same session.
    {
        let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read"), ("FAKE_AGENT_SEGMENT_CALLS", "1")]));
        let surface = Surface::default();
        let turns = Turns { summary: Some(Ok("SHOULD_NOT_ROLL_OVER")), calls: Some(tools.calls(&surface)), auto_compact: true, ..Turns::default() };
        let release = async {
            surface.until_context(264_000).await;
            tools.release.add_permits(1);
        };
        let (end, ()) = tokio::join!(world.ask(&surface, "withdrawcancel 264000 28000 1048576", turns), release);
        assert!(completed_text(&end).contains("session=sess-1"), "withdrawn rollover must stay on same session: {end:?}");
        assert_eq!(world.logged("start acp"), 1, "withdrawn rollover must not open a fresh session");
        assert_unique_multi_segment_call_ids(&surface, "compaction-withdrawn");
    }

    // 2. Failed mid-turn compaction continuation on the same session.
    {
        let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read"), ("FAKE_AGENT_SEGMENT_CALLS", "1")]));
        let surface = Surface::default();
        let turns = Turns { mid_turn_summary: Some(Err("summary unavailable")), calls: Some(tools.calls(&surface)), auto_compact: true, ..Turns::default() };
        let release = async {
            surface.until_context(255_999).await;
            tools.release.add_permits(1);
        };
        let (end, ()) = tokio::join!(world.ask(&surface, "inflightcompact 255999 1048576 slow", turns), release);
        assert!(completed_text(&end).contains("session=sess-1"), "failed compaction must stay on same session: {end:?}");
        assert_eq!(world.logged("start acp"), 1, "failed compaction must not open a fresh session");
        assert_unique_multi_segment_call_ids(&surface, "failed-mid-turn-compaction");
    }

    // 3. `max_tokens` recovery continuation on the same session.
    {
        let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read"), ("FAKE_AGENT_SEGMENT_CALLS", "1")]));
        let surface = Surface::default();
        let turns = Turns { calls: Some(tools.calls(&surface)), ..Turns::default() };
        let end = world.ask(&surface, "stopreason_n 1 max_tokens", turns).await;
        assert!(matches!(&end, TurnEnd::Completed { stop_reason: Some(r), .. } if r == "end_turn"), "{end:?}");
        assert_unique_multi_segment_call_ids(&surface, "max-tokens-recovery");
    }
}

#[tokio::test]
async fn multi_segment_mid_turn_rollover_issues_unique_call_ids_across_sessions() {
    let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read"), ("FAKE_AGENT_SEGMENT_CALLS", "1")]));
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("MIXDOG_MID_TURN_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };

    let end = world.ask(&surface, "midcompact 260687 1048576 read shell", turns).await;
    let tool_calls = match &end {
        TurnEnd::Completed { tool_calls, .. } => *tool_calls,
        other => panic!("expected TurnEnd::Completed after mid-turn rollover, got {other:?}"),
    };
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction must fire once");
    assert_eq!(world.logged("start acp"), 2, "rollover must open a fresh session");
    assert_eq!(tool_calls, 4, "accumulated tool_calls across old + fresh sessions must count 2 handed + 2 native calls without double-counting");
    assert_unique_multi_segment_call_ids(&surface, "mid-turn-rollover");
}
