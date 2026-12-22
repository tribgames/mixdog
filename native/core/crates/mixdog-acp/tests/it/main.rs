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
                let request = whoami_search("acp-antigravity".into());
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

/// Whether a committed row of `surface` holds `text`.
fn shown(surface: &Surface, text: &str) -> bool {
    surface.rows().iter().any(|row| row.to_string().contains(text))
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

/// The session's `media` tool, whose generation runs until the test lets it end: it asks to go on in the background once the
/// test says its own wait is over, and tells the test that its call was stopped.
struct Generation {
    spec: ToolSpec,
    ran: Ran,
    release: Arc<tokio::sync::Semaphore>,
    wait_over: CancellationToken,
    stopped: CancellationToken,
}

#[async_trait]
impl Tool for Generation {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, ctx: &ToolContext, arguments: Value) -> ToolOutcome {
        struct Stopped(CancellationToken, CancellationToken);
        impl Drop for Stopped {
            fn drop(&mut self) {
                if self.0.is_cancelled() {
                    self.1.cancel();
                }
            }
        }
        let _stopped = Stopped(ctx.cancel.clone(), self.stopped.clone());
        self.ran.lock().unwrap().push((ctx.thread_id.clone(), self.spec.name.to_string(), arguments.clone()));
        let asks = async {
            self.wait_over.cancelled().await;
            if let Some(background) = &ctx.options.background {
                background.go_on(mixdog_core_api::domain::tool::BackgroundAsk::WaitOver);
            }
            std::future::pending::<()>().await;
        };
        tokio::select! {
            permit = self.release.acquire() => permit.expect("the test's release").forget(),
            () = asks => {}
        }
        Ok(ToolOutput { parts: vec![ToolPart::Text(format!("media ended with {arguments}"))], ..ToolOutput::default() })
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
    /// Lets a call of [`SLOW`] or a [`Generation`] end.
    release: Arc<tokio::sync::Semaphore>,
    /// Ends the [`Generation`]s' own wait, and tells that one was stopped.
    generation: (CancellationToken, CancellationToken),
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
        let generation = (CancellationToken::new(), CancellationToken::new());
        let (wait_over, stopped) = generation.clone();
        set.push(Arc::new(Generation { spec: spec("media"), ran: ran.clone(), release: release.clone(), wait_over, stopped }));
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
            generation,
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
                background: Some(mixdog_agent::tools::ToolBackground { wake: None, calls: self.board.clone() }),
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
            signal: None,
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

    /// [`Tools::prompt`] whose first call runs past the agent's deadline for it, which passes once the call runs ([`pass`]).
    /// A turn that ends before any call ran fails the test with its end.
    async fn prompt_past_the_deadline(&self, world: &World, surface: &Surface, text: &str) -> TurnEnd {
        let deadline = world.preset.quirks.mcp_call_deadline.expect("the agent's deadline");
        let runs = within("the call", async {
            while self.ran.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        let mut prompt = std::pin::pin!(self.prompt(world, surface, text));
        tokio::select! {
            end = &mut prompt => {
                assert!(!self.ran.lock().unwrap().is_empty(), "the turn ended before its call ran: {end:?}");
                return end;
            }
            () = runs => {}
        }
        tokio::join!(prompt, pass(deadline)).0
    }
}

/// `time` passes at once on the clock of the code under test. The clock is paused and a sleep of the whole time is awaited:
/// a paused clock moves only to the next deadline, once all that runs is idle, so every timer armed before with an earlier
/// deadline fires, and what it wakes runs, before the sleep ends. The test's own budget ([`within`]) is real time, which
/// this moves not.
async fn pass(time: Duration) {
    tokio::time::pause();
    tokio::time::sleep(time).await;
    tokio::time::resume();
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

/// The user's approval of the agent's tool for the rest of the session, from its card.
async fn remembered(world: &World, tools: &Tools) {
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true, "remember": "session" })));
    let end = within("the turn", world.prompt_with(&thread(), &surface, "askrun ls", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:once");
    assert_eq!(surface.0.asks.lock().unwrap().len(), 1, "the session's gate asked, on the call's card");
}

/// What opens a session on the shared server beside another session's turn.
#[derive(Clone, Copy, Debug)]
enum Opener {
    Chat,
    Search,
    Image,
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

/// The official server's preset as it ships: held at one version, the registry not followed.
fn hold(preset: &mut AgentPreset, _: &std::path::Path) {
    let shipped = mixdog_acp::preset::test_presets().into_iter().find(|preset| preset.id == "antigravity").expect("the official preset");
    let (Distribution::Registry { source: held, .. }, Distribution::Registry { source, .. }) = (shipped.distribution, &mut preset.distribution) else {
        panic!("the official server is a registry agent")
    };
    *source = held;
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

mod account_and_quota;
mod calls_and_cards;
mod cli_install_and_sign_in;
mod context_window;
mod handed_tools;
mod image;
mod mid_turn_compaction;
mod official_install_and_sign_in;
mod per_session_server;
mod permissions;
mod protocol_edges;
mod questions;
mod rollover;
mod routes_and_files;
mod shared_server;
mod shared_server_recovery;
/// A search request for `whoami` on the agent `provider` serves, as the search tool sends one.
fn whoami_search(provider: String) -> mixdog_tools::web::AcpSearchRequest {
    mixdog_tools::web::AcpSearchRequest {
        provider,
        model: "default".into(),
        effort: None,
        query: "whoami".into(),
        site: None,
        locale: None,
        max_results: 5,
        context_size: "low".into(),
    }
}

mod turn_basics;
