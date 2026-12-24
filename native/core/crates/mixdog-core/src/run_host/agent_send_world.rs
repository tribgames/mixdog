//! The production [`SendWorld`] of the agent tool's `send` path: what `createSendFlow` borrows
//! of the session manager (`mgr`) and the session surface (`sessionSurface`) in the daemon, where
//! both are the agent tree (`standalone/session-service/agent-tree.mjs` `agentManager` and
//! `agentSurface`, wired in `agent-tool.mjs:69`).
//!
//! The daemon's agent manager has no `updateSessionRoute`, `holdSessionRoute` or
//! `enqueuePendingMessage` (the flow calls them optionally), and its surface is canonical and
//! runs every agent child, so those three are no-ops and the pending queue is absent.

use std::collections::BTreeMap;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::agent_tool::flow::handoff::handoff_content;
use mixdog_agent::agent_tool::flow::send::ROUTE_SESSION_FIELDS;
use mixdog_agent::agent_tool::flow::world::SendWorld;
use mixdog_agent::agent_tool::scope::clean_str;
use mixdog_ai::service::admin_route::Obj;
use mixdog_ai::service::admin_route::truthy;
use mixdog_core_api::CallContext;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::Reply;
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::OpId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_config::config::Config;
use mixdog_core_ports::ports::route::ChatRouteSetter;
use mixdog_core_ports::ports::route::FollowOptions;
use mixdog_core_run::run_host::route_chain::BotRoutes;
use mixdog_core_run::run_host::route_chain::route_candidates;
use mixdog_core_session::session::Clock;
use mixdog_core_session::session::SessionDirectory;
use mixdog_core_session::session::agent_registry::AgentRegistry;
use mixdog_core_session::session::agent_registry::LiveSessions;
use mixdog_core_session::session::agent_registry::Row;
use mixdog_core_session::session::delegation::rebind_patch;
use mixdog_core_session::session::delete::is_session_id;
use mixdog_core_session::session::run_stamps::Records;
use mixdog_core_session::session::runtime_facts::RuntimeFacts;
use mixdog_protocol::thread::QUEUE_ONLY_IDLE;
use mixdog_rt::CancellationToken;
use mixdog_rt::InteractiveIo;
use mixdog_store::blobs::BlobStore;
use mixdog_store::schema::bounded::Digest;
use mixdog_tools::orch::util::PortError;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::agent_spawn_world::SessionRuns;

/// `ACTIVE_STAGES` (`tool-def.mjs`), compared as is (`ACTIVE_STAGES.has(stage)`).
const ACTIVE_STAGES: [&str; 6] = ["connecting", "requesting", "streaming", "tool_running", "running", "cancelling"];

/// What the world refuses with. The first two are the agent tree's own messages.
#[derive(Debug, thiserror::Error, PartialEq)]
pub enum SendWorldError {
    /// `agent session is closed`: no descriptor, or a closed one.
    #[error("agent session is closed")]
    Closed,
    /// `agent follow-up was not accepted`: the runtime refused the queued prompt.
    #[error("agent follow-up was not accepted")]
    NotAccepted,
    /// The prompt could not be handed to the session.
    #[error("{0}")]
    Submit(String),
    #[error("{0}")]
    Port(String),
}

fn port_message(error: PortError) -> SendWorldError {
    SendWorldError::Port(match error {
        PortError::Invalid { reason, .. } => reason,
        PortError::Denied(message) => message,
        PortError::Refused { message, .. }
        | PortError::Unavailable { message, .. }
        | PortError::NotFound { message, .. }
        | PortError::Failed { message, .. } => message,
        PortError::Cancelled => "cancelled".to_owned(),
    })
}

/// `mgr.getSession(id)` as the registry answers it.
#[async_trait]
pub trait SessionRows: Send + Sync {
    async fn row(&self, id: &str) -> Option<Row>;
    /// `registry.assertAdmission(id, epoch)` (`agent-registry.mjs:59`).
    fn assert_admission(&self, id: &str, epoch: Option<u64>) -> Result<u64, String>;
}

#[async_trait]
impl SessionRows for AgentRegistry {
    async fn row(&self, id: &str) -> Option<Row> {
        self.session_row(id).await
    }

    fn assert_admission(&self, id: &str, epoch: Option<u64>) -> Result<u64, String> {
        AgentRegistry::assert_admission(self, id, epoch)
    }
}

/// The saved agent configuration (`cfgMod.loadConfig()`).
pub trait AgentConfig: Send + Sync {
    fn agent(&self) -> Obj;
}

impl AgentConfig for Config {
    fn agent(&self) -> Obj {
        Config::agent(self)
    }
}

/// A session's header write (`saveSessionAsync(record, { expectedGeneration: record.generation })` of the
/// delegation rebind, `delegation.mjs:227`).
#[async_trait]
pub trait HeaderWrites: Send + Sync {
    /// `expected_generation`: the generation of the record the patch was computed from. A record that has
    /// moved past it (detached or closed since) refuses the write, which is no error: the save is dropped.
    async fn patch(&self, session: &str, set: Map<String, Value>, expected_generation: Option<f64>) -> Result<(), SendWorldError>;
}

/// [`HeaderWrites`] over the session directory's thread requests.
pub struct ThreadHeaders(pub Arc<mixdog_core_session::session::thread_state::SessionThreads>);

#[async_trait]
impl HeaderWrites for ThreadHeaders {
    async fn patch(&self, session: &str, set: Map<String, Value>, expected_generation: Option<f64>) -> Result<(), SendWorldError> {
        self.0.patch_header_fenced(&ThreadId::from(session), expected_generation, set, Vec::new()).await.map(|_| ()).map_err(port_message)
    }
}

/// What the runtime did with a follow-up that may only join a running turn's queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Submitted {
    /// An accepted send stays queued even if the reply lacks the id needed for scoped undo.
    Queued(Option<String>),
    /// No turn was running when the runtime took the prompt: nothing was started or queued.
    Idle,
    Refused,
}

/// `runtime.submitAsync(content, { priority: 'next' })` of a loaded session, and the queue it
/// leaves.
#[async_trait]
pub trait TurnQueue: Send + Sync {
    /// What the runtime did with the prompt (`content` is the text, or the text with the forwarded
    /// attachment parts; `context` the follow-up's own; `sizes` the stored files' sizes by
    /// `attachmentRef`, for the message's attachment records).
    async fn submit_next(
        &self,
        session: &str,
        content: Value,
        submission: &str,
        context: Option<String>,
        sizes: BTreeMap<String, u32>,
    ) -> Result<Submitted, SendWorldError>;
}

/// `runtime.getState()` of a session this process hosts, as the agent tree reads it.
pub trait RuntimeStates: Send + Sync {
    fn facts(&self, session: &str) -> Option<RuntimeFacts>;
}

impl RuntimeStates for SessionDirectory {
    fn facts(&self, session: &str) -> Option<RuntimeFacts> {
        self.runtime_facts(&ThreadId::from(session))
    }
}

/// `attachmentBlobSize(ref, claimed)` (`attachments/store.mjs:398`): the stored file's size, or
/// nothing when it is not on disk (the claimed size stands then).
#[async_trait]
pub trait BlobSizes: Send + Sync {
    async fn size(&self, reference: &str) -> Result<Option<u64>, SendWorldError>;
}

/// [`BlobSizes`] over the blob store, read on the interactive lane.
pub struct StoreBlobSizes {
    pub blobs: BlobStore,
    pub io: InteractiveIo,
}

#[async_trait]
impl BlobSizes for StoreBlobSizes {
    async fn size(&self, reference: &str) -> Result<Option<u64>, SendWorldError> {
        let Ok(digest) = Digest::try_from(format!("sha256:{reference}")) else { return Ok(None) };
        let blobs = self.blobs.clone();
        // The size gates an agent's send: a full lane is waited out, not a failed send.
        mixdog_core_base::support::on_lane_wait(self.io, &CancellationToken::new(), move |lane| blobs.len(lane, &digest))
            .await
            .map_err(|error| SendWorldError::Submit(format!("{error:?}")))?
            .map_err(|error| SendWorldError::Submit(error.to_string()))
    }
}

/// [`TurnQueue`] over the session directory: the internal `turn/start`, which a running turn
/// queues at the entry's priority.
pub struct DirectoryQueue {
    pub directory: Arc<SessionDirectory>,
}

#[async_trait]
impl TurnQueue for DirectoryQueue {
    async fn submit_next(
        &self,
        session: &str,
        content: Value,
        submission: &str,
        context: Option<String>,
        sizes: BTreeMap<String, u32>,
    ) -> Result<Submitted, SendWorldError> {
        let thread = ThreadId::from(session);
        let Some(handle) = self.directory.handle(&thread) else {
            return Err(SendWorldError::Submit(format!("agent session {session} is not loaded")));
        };
        let op = OpId::from(submission.to_owned());
        let mut options = json!({ "clientSubmissionId": submission, "priority": "next", "queueOnly": true });
        if let Some(context) = context {
            options["context"] = Value::String(context);
        }
        if !sizes.is_empty() {
            options["attachmentSizes"] = json!(sizes);
        }
        let params = json!({ "threadId": thread, "opId": op, "input": { "prompt": content, "options": options } });
        let ctx = CallContext::internal("agent-message");
        match handle.request(CoreRequest { method: Method("turn/start"), params, op: Some(op.clone()), ctx }).await {
            Ok(Reply::Value(value)) if value["kind"] == "queued" => {
                Ok(Submitted::Queued(value["queuedId"].as_str().filter(|id| !id.is_empty()).map(str::to_owned)))
            }
            Ok(_) => Ok(Submitted::Refused),
            Err(CoreError::DomainError { code: Some(code), .. }) if &*code == QUEUE_ONLY_IDLE => Ok(Submitted::Idle),
            Err(error) => Err(SendWorldError::Submit(format!("{error:?}"))),
        }
    }
}

/// `Number(value) || 0`.
fn number(value: Option<&Value>) -> f64 {
    let n = match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => mixdog_js::string_to_number(s),
        Some(Value::Bool(b)) => f64::from(u8::from(*b)),
        _ => 0.0,
    };
    if n.is_nan() { 0.0 } else { n }
}

fn text(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).map(clean_str).unwrap_or_default()
}

/// `a || b` over strings.
fn either(value: &Value, a: &str, b: &str) -> String {
    let first = text(value, a);
    if first.is_empty() { text(value, b) } else { first }
}

/// `storedAgentCandidate` (`agent-rehydrate.mjs`): the sessions the agent tree holds, which are
/// the only ones its manager answers.
fn is_agent_child(session: &Value) -> bool {
    let id = text(session, "id");
    if !is_session_id(&id) {
        return false;
    }
    let parent = either(session, "parentSessionId", "ownerSessionId");
    if !is_session_id(&parent) || parent == id {
        return false;
    }
    either(session, "visibility", "sessionVisibility").to_lowercase() == "agent-only"
        || session.as_object().is_some_and(mixdog_store::agent_mode::is_agent_owner)
}

pub struct AgentSendWorld {
    pub sessions: Arc<dyn SessionRows>,
    pub live: Arc<dyn LiveSessions>,
    pub runtime: Arc<dyn RuntimeStates>,
    pub blob_sizes: Arc<dyn BlobSizes>,
    pub clock: Arc<dyn Clock>,
    pub config: Arc<dyn AgentConfig>,
    pub bots: Arc<dyn BotRoutes>,
    pub routes: Arc<dyn ChatRouteSetter>,
    pub queue: Arc<dyn TurnQueue>,
    pub records: Arc<dyn Records>,
    pub runs: Arc<dyn SessionRuns>,
    pub headers: Arc<dyn HeaderWrites>,
}

impl AgentSendWorld {
    /// The agent tree's descriptor (`registry.get`) of an open child.
    async fn open_child(&self, session: &Value) -> Result<String, SendWorldError> {
        let id = text(session, "id");
        match SendWorld::session(self, &id).await {
            Some(held) if held.get("closed") != Some(&Value::Bool(true)) => Ok(id),
            _ => Err(SendWorldError::Closed),
        }
    }
}

#[async_trait]
impl SendWorld for AgentSendWorld {
    /// `mgr.getSession(id)` (`agent-tree.mjs` `agentDescriptor`).
    ///
    /// The descriptor's status follows the live runtime: a closed one keeps its own (`closed`
    /// when it has none), else a runtime this process hosts that is `stateBusy` reads `running`
    /// and an idle one that was `running` reads `idle`; `stage` is the status. `messageCount` is
    /// the runtime's item count when it has items, else the descriptor's; `updatedAt` the
    /// descriptor's, else now.
    async fn session(&self, session_id: &str) -> Option<Value> {
        let mut row = self.sessions.row(session_id).await.filter(|row| is_agent_child(&Value::Object(row.clone())))?;
        let facts = self.runtime.facts(session_id);
        let own = row.get("status").and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
        let status = match (&facts, row.get("closed") == Some(&Value::Bool(true))) {
            (_, true) => own.unwrap_or_else(|| "closed".to_owned()),
            (Some(facts), false) if facts.state_busy() => "running".to_owned(),
            (Some(_), false) => own.filter(|s| s != "running").unwrap_or_else(|| "idle".to_owned()),
            (None, false) => own.unwrap_or_else(|| "idle".to_owned()),
        };
        row.insert("status".into(), Value::String(status.clone()));
        row.insert("stage".into(), Value::String(status));
        let items = facts.map_or(0, |facts| facts.items);
        let count = if items > 0 { items as f64 } else { number(row.get("messageCount")).max(0.0) };
        row.insert("messageCount".into(), json!(count as u64));
        if !truthy(row.get("updatedAt")) {
            row.insert("updatedAt".into(), json!(self.clock.now_ms()));
        }
        Some(Value::Object(row))
    }

    async fn hydrate_route_session(&self, session: &mut Value) -> bool {
        if !is_agent_child(session) || session.get("closed") == Some(&Value::Bool(true)) {
            return false;
        }
        let id = text(session, "id");
        let Some(mut fields) = self.records.record_fields(&id, &ROUTE_SESSION_FIELDS).await else {
            tracing::warn!(session_id = %id, "agent send: session record unavailable; keeping current route");
            return false;
        };
        if let Some(map) = session.as_object_mut() {
            for key in ROUTE_SESSION_FIELDS {
                match fields.shift_remove(key) {
                    Some(value) => {
                        map.insert(key.to_owned(), value);
                    }
                    None => {
                        map.shift_remove(key);
                    }
                }
            }
        }
        true
    }

    /// `canUseSessionSurface`: the surface runs every session of its tree (`canRun`).
    async fn surface_runs(&self, session: &Value) -> bool {
        SendWorld::session(self, &text(session, "id")).await.is_some()
    }

    /// `agentSurface.canonical`.
    fn canonical_surface(&self) -> bool {
        true
    }

    /// `views.isSessionBusy` (`job-views.mjs:27`): a running turn, else the runtime's stage, which
    /// is the descriptor's own when no progress snapshot exists.
    async fn is_busy(&self, session_id: &str) -> bool {
        let Some(session) = SendWorld::session(self, session_id).await else { return false };
        if self.live.running(session_id) {
            return true;
        }
        let stage = self.live.runtime_stage(session_id).filter(|s| !s.is_empty()).unwrap_or_else(|| {
            let own = either(&session, "stage", "status");
            if own.is_empty() { "idle".to_owned() } else { own }
        });
        ACTIVE_STAGES.contains(&stage.as_str())
    }

    /// `await flushPendingSessionConfigWrites(); cfgMod.loadConfig()` (`send-flow.mjs:226`): a
    /// write here is durable before it answers, so nothing is pending.
    async fn load_config(&self) -> Result<Option<Obj>, String> {
        Ok(Some(self.config.agent()))
    }

    /// `configuredAgentRouteCandidates` (`agent-route-config.mjs:150`).
    async fn route_candidates(&self, config: &Obj, agent: &str) -> Result<Vec<Value>, String> {
        route_candidates(config, agent, &*self.bots).await.map_err(|error| error.to_string())
    }

    /// `typeof sessionSurface.setRoute === 'function'`.
    fn can_set_route(&self) -> bool {
        true
    }

    /// `agentSurface.setRoute` (`agent-tree.mjs:139`): the route goes through the session's own
    /// route API, session only, held for the session's next turn: the session admits it when that turn starts, so a turn
    /// already running, or one starting meanwhile, keeps the route it started on.
    async fn set_route(&self, session: &Value, route: &Value) -> Result<(), String> {
        let id = self.open_child(session).await.map_err(|e| e.to_string())?;
        let mut pick = route.as_object().cloned().unwrap_or_default();
        let preset = pick.shift_remove("presetName");
        pick.insert("sessionOnly".into(), Value::Bool(true));
        let follow = FollowOptions { switch_established: true, defer_until_next_turn: true, ..FollowOptions::default() };
        self.routes.set_route(&ThreadId::from(id.as_str()), pick, follow).await.map_err(|e| port_message(e).to_string())?;
        match preset {
            Some(preset) => self.headers.patch(&id, Map::from_iter([("presetName".to_owned(), preset)]), None).await.map_err(|e| e.to_string()),
            None => Ok(()),
        }
    }

    /// The daemon's manager has no `updateSessionRoute` (`mgr.updateSessionRoute?.()`).
    fn update_session_route(&self, _: &str, _: &Value, _: &Value, _: bool) {}

    /// The daemon's manager has no `holdSessionRoute`.
    fn hold_session_route(&self, _: &str, _: Option<&Value>) {}

    /// `agentSurface.enqueueTurn` (`agent-tree.mjs:170`): the cancel epoch is read first (:173)
    /// and checked again once the runtime took the prompt (:185).
    async fn enqueue_turn(
        &self,
        session: &Value,
        submission: &str,
        prompt: &str,
        attachments: &[Value],
        context: Option<&Value>,
    ) -> Result<Option<Value>, String> {
        let id = self.open_child(session).await.map_err(|e| e.to_string())?;
        let epoch = self.sessions.assert_admission(&id, None)?;
        if !self.runtime.facts(&id).is_some_and(|facts| facts.state_busy()) {
            return Ok(None);
        }
        let context = context.map(|c| match c {
            Value::String(text) => text.clone(),
            other => mixdog_js::value_to_string(other),
        });
        let content = handoff_content(prompt, attachments);
        // `attachmentsForIntake` sizes a stored attachment's record by its file, the claimed size
        // only when the file is not there; the content part keeps the claimed size.
        let mut sizes = BTreeMap::new();
        for part in content.as_array().into_iter().flatten().skip(1) {
            let Some(reference) = part.get("attachmentRef").and_then(Value::as_str) else { continue };
            if let Some(size) = self.blob_sizes.size(reference).await.map_err(|e| e.to_string())? {
                sizes.insert(reference.to_owned(), u32::try_from(size).map_err(|_| format!("attachment {reference} is too large"))?);
            }
        }
        let queued_id = match self.queue.submit_next(&id, content, submission, context, sizes).await.map_err(|e| e.to_string())? {
            Submitted::Queued(id) => id,
            Submitted::Idle => return Ok(None),
            Submitted::Refused => return Err(SendWorldError::NotAccepted.to_string()),
        };
        self.sessions.assert_admission(&id, Some(epoch))?;
        let depth = self.runtime.facts(&id).map(|facts| facts.queued);
        let mut receipt = json!({ "queueDepth": depth });
        if let Some(queued_id) = queued_id {
            receipt["queuedId"] = Value::String(queued_id);
        }
        Ok(Some(receipt))
    }

    /// The daemon's manager has no `enqueuePendingMessage`.
    fn enqueue_pending(&self, _: &str, _: &str, _: &[Value]) -> Option<u64> {
        None
    }

    /// `rebindDelegation(sessionId, callerSessionId)` (`delegation.mjs:196`): the patch is
    /// computed by the session layer and saved to the header.
    async fn rebind_delegation(&self, session_id: &str, caller_session_id: Option<&str>) -> Result<(), String> {
        let (id, caller) = (clean_str(session_id), caller_session_id.map(clean_str).unwrap_or_default());
        if id.is_empty() || caller.is_empty() || caller == id {
            return Ok(());
        }
        // `loadRecord(id)`: the record the patch is computed from names the generation the save is issued for.
        let expected = self.records.record(&id).await.and_then(|record| record.get("generation").and_then(Value::as_f64));
        let run = self.runs.run_of(&caller).await;
        let Some(patch) = rebind_patch(&id, &caller, run, self.live.running(&id), &*self.records).await else { return Ok(()) };
        self.headers.patch(&id, patch, expected).await.map_err(|e| e.to_string())
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::sync::Mutex;

    use mixdog_core_ports::ports::route::Route;
    use mixdog_store::schema::record::Header;

    use super::*;

    fn row(value: Value) -> Row {
        value.as_object().unwrap().clone()
    }

    fn child(id: &str) -> Row {
        row(json!({ "id": id, "parentSessionId": "sess_parent", "owner": "agent", "agent": "worker", "status": "idle" }))
    }

    /// The rows, and whether a cancellation began after the epoch was read.
    struct Rows(Vec<Row>, bool);
    #[async_trait]
    impl SessionRows for Rows {
        async fn row(&self, id: &str) -> Option<Row> {
            self.0.iter().find(|r| r.get("id").and_then(Value::as_str) == Some(id)).cloned()
        }
        fn assert_admission(&self, id: &str, epoch: Option<u64>) -> Result<u64, String> {
            match (epoch, self.1) {
                (Some(_), true) => Err(format!("agent session {id} was cancelled during admission")),
                _ => Ok(epoch.unwrap_or(7)),
            }
        }
    }

    #[derive(Default)]
    pub(in crate::run_host) struct Live {
        running: Vec<String>,
        work: Vec<String>,
        /// Loaded with nothing to do.
        idle: Vec<String>,
        /// Loaded with a compaction running.
        command: Vec<String>,
        items: usize,
        stage: Option<String>,
    }
    impl LiveSessions for Live {
        fn while_idle(&self, _session: &str, at: &mut dyn FnMut() -> bool) -> bool {
            at()
        }

        fn loaded(&self) -> Vec<String> {
            self.work.clone()
        }
        fn header(&self, session: &str) -> Option<Row> {
            self.work.iter().chain(&self.idle).any(|w| w == session).then(Row::new)
        }
        fn running(&self, session: &str) -> bool {
            self.running.iter().any(|r| r == session)
        }
        fn has_live_work(&self, session: &str) -> bool {
            self.work.iter().any(|w| w == session)
        }
        fn runtime_stage(&self, _: &str) -> Option<String> {
            self.stage.clone()
        }
    }

    impl RuntimeStates for Live {
        fn facts(&self, session: &str) -> Option<RuntimeFacts> {
            let has = |list: &Vec<String>| list.iter().any(|s| s == session);
            let loaded = has(&self.work) || has(&self.idle) || has(&self.command);
            loaded.then(|| RuntimeFacts { busy: false, command_busy: has(&self.command), queued: usize::from(has(&self.work)), items: self.items })
        }
    }

    pub(in crate::run_host) struct Sizes(pub(in crate::run_host) Vec<(String, u64)>);
    #[async_trait]
    impl BlobSizes for Sizes {
        async fn size(&self, reference: &str) -> Result<Option<u64>, SendWorldError> {
            Ok(self.0.iter().find(|(r, _)| r == reference).map(|(_, n)| *n))
        }
    }

    pub(in crate::run_host) struct Now;
    impl Clock for Now {
        fn now_ms(&self) -> i64 {
            1_700_000_000_000
        }
    }
    impl mixdog_agent::env::Clock for Now {
        fn now_ms(&self) -> i64 {
            1_700_000_000_000
        }
    }

    struct Agent;
    impl AgentConfig for Agent {
        fn agent(&self) -> Obj {
            row(json!({ "agents": { "worker": { "provider": "p", "model": "m" } } }))
        }
    }

    pub(in crate::run_host) struct NoBots;
    #[async_trait]
    impl BotRoutes for NoBots {
        async fn bot_route(&self, _: &str) -> Result<Option<Option<Value>>, mixdog_core_run::run_host::route_chain::RouteReadUnavailable> {
            Ok(None)
        }
        async fn stored_bot_route(&self, _: &str) -> Result<Option<Value>, mixdog_core_run::run_host::route_chain::RouteReadUnavailable> {
            Ok(None)
        }
    }

    #[derive(Default)]
    pub(in crate::run_host) struct Routes(pub(in crate::run_host) Mutex<Vec<(String, Route, FollowOptions)>>);
    #[async_trait]
    impl ChatRouteSetter for Routes {
        async fn set_route(&self, thread: &ThreadId, pick: Route, follow: FollowOptions) -> Result<(), PortError> {
            self.0.lock().unwrap().push((thread.as_str().to_owned(), pick, follow));
            Ok(())
        }
    }

    pub(in crate::run_host) struct Queue {
        pub(in crate::run_host) accept: bool,
        /// The worker's turn ended after the busy check: the runtime has none to join.
        pub(in crate::run_host) ended: bool,
        pub(in crate::run_host) submitted: Mutex<Vec<(String, Value, Option<String>)>>,
        pub(in crate::run_host) sizes: Mutex<Vec<BTreeMap<String, u32>>>,
    }
    #[async_trait]
    impl TurnQueue for Queue {
        async fn submit_next(
            &self,
            session: &str,
            content: Value,
            submission: &str,
            context: Option<String>,
            sizes: BTreeMap<String, u32>,
        ) -> Result<Submitted, SendWorldError> {
            self.sizes.lock().unwrap().push(sizes);
            assert!(submission.starts_with("agent-message-"));
            self.submitted.lock().unwrap().push((session.to_owned(), content, context));
            Ok(match (self.ended, self.accept) {
                (true, _) => Submitted::Idle,
                (false, true) => Submitted::Queued(None),
                (false, false) => Submitted::Refused,
            })
        }
    }

    pub(in crate::run_host) struct Stored(pub(in crate::run_host) Mutex<Vec<(String, Header)>>);
    #[async_trait]
    impl Records for Stored {
        async fn record(&self, session: &str) -> Option<Header> {
            self.0.lock().unwrap().iter().find(|(id, _)| id == session).map(|(_, h)| h.clone())
        }
    }

    pub(in crate::run_host) struct NoRuns;
    #[async_trait]
    impl SessionRuns for NoRuns {
        async fn run_of(&self, _: &str) -> Option<Value> {
            None
        }
    }

    #[derive(Default)]
    struct Written(Mutex<Vec<(String, Map<String, Value>, Option<f64>)>>);
    #[async_trait]
    impl HeaderWrites for Written {
        async fn patch(&self, session: &str, set: Map<String, Value>, expected_generation: Option<f64>) -> Result<(), SendWorldError> {
            self.0.lock().unwrap().push((session.to_owned(), set, expected_generation));
            Ok(())
        }
    }

    pub(in crate::run_host) struct Rig {
        pub(in crate::run_host) world: AgentSendWorld,
        pub(in crate::run_host) routes: Arc<Routes>,
        queue: Arc<Queue>,
        written: Arc<Written>,
    }

    pub(in crate::run_host) fn rig(rows: Vec<Row>, live: Live, accept: bool, records: Vec<(String, Header)>) -> Rig {
        let (routes, written) = (Arc::new(Routes::default()), Arc::new(Written::default()));
        let queue = Arc::new(Queue { accept, ended: false, submitted: Mutex::default(), sizes: Mutex::default() });
        let live = Arc::new(live);
        let world = AgentSendWorld {
            sessions: Arc::new(Rows(rows, false)),
            live: live.clone(),
            runtime: live,
            blob_sizes: Arc::new(Sizes(vec![("a".repeat(64), 11)])),
            clock: Arc::new(Now),
            config: Arc::new(Agent),
            bots: Arc::new(NoBots),
            routes: routes.clone(),
            queue: queue.clone(),
            records: Arc::new(Stored(Mutex::new(records))),
            runs: Arc::new(NoRuns),
            headers: written.clone(),
        };
        Rig { world, routes, queue, written }
    }

    #[tokio::test]
    async fn only_the_agent_trees_children_are_sessions() {
        let lead = row(json!({ "id": "sess_lead" }));
        let no_parent = row(json!({ "id": "sess_a", "owner": "agent" }));
        let self_parent = row(json!({ "id": "sess_a", "parentSessionId": "sess_a", "owner": "agent" }));
        let owned = row(json!({ "id": "sess_o", "ownerSessionId": "sess_parent", "visibility": " Agent-Only " }));
        let rig = rig(vec![child("sess_c"), lead, no_parent, self_parent, owned], Live::default(), true, vec![]);
        assert!(rig.world.session("sess_c").await.is_some());
        assert!(rig.world.session("sess_o").await.is_some());
        for id in ["sess_lead", "sess_a", "sess_none"] {
            assert!(rig.world.session(id).await.is_none(), "{id}");
        }
        assert!(rig.world.surface_runs(&json!({ "id": "sess_c" })).await);
        assert!(!rig.world.surface_runs(&json!({ "id": "sess_lead" })).await);
    }

    #[tokio::test]
    async fn busy_is_a_running_turn_or_an_active_stage() {
        let busy = |live: Live| async move { rig(vec![child("sess_c")], live, true, vec![]).world.is_busy("sess_c").await };
        assert!(busy(Live { running: vec!["sess_c".into()], ..Live::default() }).await);
        assert!(busy(Live { stage: Some("streaming".into()), ..Live::default() }).await);
        assert!(!busy(Live { stage: Some("idle".into()), ..Live::default() }).await);
        assert!(!busy(Live::default()).await, "the descriptor's own status is idle");
        let none = rig(vec![], Live { running: vec!["sess_c".into()], ..Live::default() }, true, vec![]);
        assert!(!none.world.is_busy("sess_c").await, "no descriptor, no runtime");
    }

    #[tokio::test]
    async fn a_busy_session_queues_the_prompt_and_answers_the_depth() {
        let live = Live { work: vec!["sess_c".into()], ..Live::default() };
        let rig = rig(vec![child("sess_c")], live, true, vec![]);
        let session = rig.world.session("sess_c").await.unwrap();
        let queued = rig.world.enqueue_turn(&session, "agent-message-next", "next", &[], None).await.unwrap();
        assert_eq!(queued, Some(json!({ "queueDepth": 1 })));
        assert_eq!(*rig.queue.submitted.lock().unwrap(), [("sess_c".to_owned(), json!("next"), None)]);

        let idle = self::rig(vec![child("sess_c")], Live::default(), true, vec![]);
        assert_eq!(idle.world.enqueue_turn(&session, "agent-message-x", "x", &[], None).await.unwrap(), None, "an idle session runs a job instead");
    }

    #[tokio::test]
    async fn busy_sends_return_the_queue_ids_needed_for_scoped_undo() {
        use mixdog_core_api::RunControl;
        use mixdog_core_session::eventually_on;
        use mixdog_core_session::session::{RunOutcome, testing, tests};

        let sessions = testing::Rig::new();
        sessions.set_script(Arc::new(|run| {
            Box::pin(async move {
                run.port.input_durable().await.unwrap();
                run.cancel.cancelled().await;
                RunOutcome::Interrupted
            })
        }));
        let directory = Arc::new(SessionDirectory::new(sessions.deps()));
        let worker = tests::start_thread(&directory).await;
        let id = worker.id().as_str();
        assert_eq!(tests::turn(&worker, "earlier work", "op-start-work").await["kind"], "started");
        let running = eventually_on!(&[worker.stepped()], || worker.active_turn()).await;

        let mut world = rig(vec![child(id)], Live::default(), true, vec![]).world;
        world.runtime = directory.clone();
        world.queue = Arc::new(DirectoryQueue { directory: directory.clone() });
        let session = world.session(id).await.unwrap();
        assert!(world.is_busy(id).await);
        let keep = world.enqueue_turn(&session, "agent-message-keep", "keep", &[], None).await.unwrap().unwrap();
        let undo = world.enqueue_turn(&session, "agent-message-undo", "undo", &[], None).await.unwrap().unwrap();
        let retained = keep["queuedId"].as_str().expect("first queue id");
        let removed = undo["queuedId"].as_str().expect("second queue id");
        assert_ne!(retained, removed);

        // Use only the receipt returned to the send flow, as Undo does. Never pick an entry by position.
        let op = OpId::from("op-drop");
        worker
            .request(CoreRequest {
                method: Method("thread/queue/delete"),
                params: json!({ "threadId": id, "opId": op, "queuedId": removed, "restore": false }),
                op: Some(op),
                ctx: CallContext::internal("undo-scoped-stop"),
            })
            .await
            .unwrap();
        let frames = sessions.feeds.frames(id);
        let (_, _, last) = frames.iter().rev().find(|(_, method, _)| method == "thread/queue/changed").expect("queue changed");
        assert_eq!(last["queued"], json!([{ "id": retained, "text": "keep" }]));
        assert_eq!(worker.active_turn(), Some(running));
        assert!(worker.controller_live());
        directory.shutdown().await;
    }

    #[tokio::test]
    async fn a_turn_that_ends_after_the_busy_check_is_left_to_the_caller_to_run_as_a_job() {
        let live = Live { work: vec!["sess_c".into()], ..Live::default() };
        let mut rig = rig(vec![child("sess_c")], live, true, vec![]);
        rig.world.queue = Arc::new(Queue { accept: true, ended: true, submitted: Mutex::default(), sizes: Mutex::default() });
        let session = rig.world.session("sess_c").await.unwrap();
        assert_eq!(rig.world.enqueue_turn(&session, "agent-message-next", "next", &[], None).await.unwrap(), None);
    }

    #[tokio::test]
    async fn forwarded_files_are_sized_by_their_stored_file_and_ride_with_the_context() {
        let live = Live { work: vec!["sess_c".into()], ..Live::default() };
        let rig = rig(vec![child("sess_c")], live, true, vec![]);
        let reference = "a".repeat(64);
        let file = json!({ "type": "file", "attachmentRef": reference, "sizeBytes": 3, "mimeType": "text/plain", "filename": "n.txt", "data": "inline" });
        rig.world.enqueue_turn(&json!({ "id": "sess_c" }), "agent-message-x", "x", &[file], Some(&json!("more"))).await.unwrap();
        let want = json!([{ "type": "text", "text": "x" }, { "type": "file", "attachmentRef": reference, "sizeBytes": 3, "mimeType": "text/plain", "filename": "n.txt" }]);
        assert_eq!(*rig.queue.submitted.lock().unwrap(), [("sess_c".to_owned(), want, Some("more".to_owned()))], "the part keeps its claimed size");
        assert_eq!(rig.queue.sizes.lock().unwrap()[0], BTreeMap::from([(reference, 11_u32)]), "the record takes the stored file's size");
    }

    #[tokio::test]
    async fn a_file_that_is_not_stored_keeps_its_claimed_size() {
        let live = Live { work: vec!["sess_c".into()], ..Live::default() };
        let rig = rig(vec![child("sess_c")], live, true, vec![]);
        let file = json!({ "type": "file", "attachmentRef": "d".repeat(64), "sizeBytes": 3, "mimeType": "x/y", "filename": "f" });
        rig.world.enqueue_turn(&json!({ "id": "sess_c" }), "agent-message-x", "x", &[file], None).await.unwrap();
        assert_eq!(rig.queue.submitted.lock().unwrap()[0].1[1]["sizeBytes"], json!(3));
        assert!(rig.queue.sizes.lock().unwrap()[0].is_empty(), "nothing stored: the claimed size stands");
    }

    #[tokio::test]
    async fn a_cancellation_during_the_submit_refuses_the_follow_up() {
        let live = Live { work: vec!["sess_c".into()], ..Live::default() };
        let mut rig = rig(vec![child("sess_c")], live, true, vec![]);
        rig.world.sessions = Arc::new(Rows(vec![child("sess_c")], true));
        let error = rig.world.enqueue_turn(&json!({ "id": "sess_c" }), "agent-message-x", "x", &[], None).await.unwrap_err();
        assert_eq!(error, "agent session sess_c was cancelled during admission");
    }

    #[tokio::test]
    async fn a_session_reads_the_status_of_its_runtime() {
        let status = |row: Value, live: Live| async move {
            let session = rig(vec![row.as_object().unwrap().clone()], live, true, vec![]).world.session("sess_c").await.unwrap();
            (session["status"].clone(), session["stage"].clone())
        };
        let working = || Live { work: vec!["sess_c".into()], ..Live::default() };
        let loaded_idle = || Live { idle: vec!["sess_c".into()], ..Live::default() };
        let base = || json!({ "id": "sess_c", "parentSessionId": "sess_parent", "owner": "agent" });
        assert_eq!(status(base(), working()).await, (json!("running"), json!("running")), "busy runtime");
        assert_eq!(status(base(), loaded_idle()).await, (json!("idle"), json!("idle")), "no status of its own");
        let mut stored = base();
        stored["status"] = json!("running");
        assert_eq!(status(stored.clone(), Live::default()).await.0, json!("running"), "not loaded here: its own status stands");
        assert_eq!(status(stored, loaded_idle()).await.0, json!("idle"), "loaded and idle: a stale running is idle");
        let mut done = base();
        done["status"] = json!("completed");
        assert_eq!(status(done, loaded_idle()).await.0, json!("completed"));
        let mut closed = base();
        closed["closed"] = json!(true);
        assert_eq!(status(closed, working()).await.0, json!("closed"));
        let compacting = Live { command: vec!["sess_c".into()], ..Live::default() };
        assert_eq!(status(base(), compacting).await.0, json!("running"), "a compaction is busy (`commandBusy`)");
    }

    #[tokio::test]
    async fn a_session_counts_the_runtimes_items_and_is_stamped_now() {
        let at = |row: Value, live: Live| async move { rig(vec![row.as_object().unwrap().clone()], live, true, vec![]).world.session("sess_c").await.unwrap() };
        let base = || json!({ "id": "sess_c", "parentSessionId": "sess_parent", "owner": "agent", "messageCount": " 4 " });
        let items = at(base(), Live { idle: vec!["sess_c".into()], items: 9, ..Live::default() }).await;
        assert_eq!((items["messageCount"].clone(), items["updatedAt"].clone()), (json!(9), json!(1_700_000_000_000_i64)));
        let own = at(base(), Live { idle: vec!["sess_c".into()], ..Live::default() }).await;
        assert_eq!(own["messageCount"], json!(4), "no items: the descriptor\'s count");
        let mut stamped = base();
        stamped["updatedAt"] = json!(5);
        stamped["messageCount"] = json!(-3);
        let kept = at(stamped, Live::default()).await;
        assert_eq!((kept["messageCount"].clone(), kept["updatedAt"].clone()), (json!(0), json!(5)));
    }

    #[tokio::test]
    async fn a_set_route_is_session_only() {
        let rig = rig(vec![child("sess_c")], Live::default(), true, vec![]);
        rig.world.set_route(&json!({ "id": "sess_c" }), &json!({ "provider": "p", "model": "m" })).await.unwrap();
        let calls = rig.routes.0.lock().unwrap();
        assert_eq!(calls[0].0, "sess_c");
        assert_eq!(Value::Object(calls[0].1.clone()), json!({ "provider": "p", "model": "m", "sessionOnly": true }));
    }

    /// A route set on an idle agent is held for its next turn, as on a running one: the session admits it when a turn
    /// starts, so no turn starting between a busy check and the write has its route switched under it. A preset named with
    /// the route is the session's from now on.
    #[tokio::test]
    async fn a_route_is_held_for_the_next_turn_of_an_idle_agent_and_its_preset_is_kept() {
        let rig = rig(vec![child("sess_c")], Live::default(), true, vec![]);
        rig.world.set_route(&json!({ "id": "sess_c" }), &json!({ "provider": "p", "model": "m", "presetName": "__direct__" })).await.unwrap();
        let calls = rig.routes.0.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].2.switch_established && calls[0].2.defer_until_next_turn, "{:?}", calls[0].2);
        assert_eq!(Value::Object(calls[0].1.clone()), json!({ "provider": "p", "model": "m", "sessionOnly": true }));
        let written = rig.written.0.lock().unwrap();
        assert_eq!((written[0].0.as_str(), written[0].1.get("presetName")), ("sess_c", Some(&json!("__direct__"))));
    }

    #[tokio::test]
    async fn the_route_candidates_are_the_configured_ones() {
        let rig = rig(vec![], Live::default(), true, vec![]);
        let config = rig.world.load_config().await.unwrap().unwrap();
        assert_eq!(rig.world.route_candidates(&config, "worker").await.unwrap(), vec![json!({ "provider": "p", "model": "m" })]);
        assert!(rig.world.route_candidates(&config, "other").await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_rebind_without_a_distinct_caller_writes_nothing() {
        let rig = rig(vec![child("sess_c")], Live::default(), true, vec![]);
        for caller in [None, Some(""), Some(" sess_c ")] {
            rig.world.rebind_delegation("sess_c", caller).await.unwrap();
        }
        assert!(rig.written.0.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_rebind_attends_a_worker_a_chat_hands_work() {
        // The worker was started by a run; its new caller is a coding chat, so it is attended.
        let run = json!({ "kind": "schedule", "agentId": "bot", "name": "" });
        let worker = row(json!({ "id": "sess_c", "parentSessionId": "sess_chat", "owner": "agent", "agent": "worker", "run": run, "generation": 3 }));
        let chat = row(json!({ "id": "sess_chat" }));
        let records = vec![("sess_c".to_owned(), worker), ("sess_chat".to_owned(), chat)];
        let rig = rig(vec![child("sess_c")], Live::default(), true, records);
        rig.world.rebind_delegation("sess_c", Some("sess_chat")).await.unwrap();
        let written = rig.written.0.lock().unwrap();
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].0, "sess_c");
        assert_eq!(written[0].1.get("run"), Some(&Value::Null));
        assert_eq!(written[0].2, Some(3.0), "the save is issued for the generation of the record it was computed from (`delegation.mjs:227`)");
    }
}
