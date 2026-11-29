use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;

use async_trait::async_trait;
use mixdog_core_api::ids::{ConnectionId, Method};
use mixdog_core_api::service::Admit;
use mixdog_core_api::{CoreError, CoreRequest, DomainService, Reply};
use mixdog_js::{JsRegex, js_trim, js_words, json_stringify, slice_utf16, to_number, value_to_string};
use serde_json::{Map, Value, json};

pub mod maintenance;

use crate::memory::core::action::{CoreContext, run_cancellable};
use crate::memory::core::store::DeleteSettlement;
use crate::memory::ingest::SessionIngest;
use crate::memory::pg::db::Db;
use crate::memory::recall::{Recall, RecallOutcome};
use crate::memory::reply::ToolReply;
use maintenance::{Action, Maintenance};

/// The session a call belongs to, as the memory domain reads it.
#[derive(Debug, Clone)]
pub struct SessionData {
    pub id: String,
    pub messages: Vec<Value>,
}

/// What the memory domain needs from the session runtime.
#[async_trait]
pub trait SessionSource: Send + Sync {
    /// The thread's active session; None when there is none.
    async fn session(&self, thread_id: Option<&str>) -> Option<SessionData>;
    /// The working directory of the thread, if it has one.
    async fn current_cwd(&self, thread_id: Option<&str>) -> Option<String>;
    /// The configured profile title (the user's name or identity), or empty.
    async fn profile_title(&self) -> String;
}

/// The opening of a call's memory runtime ended without the database: the start of the refusal, whose cause follows it (the runtime
/// proxy's sentence, `memory-runtime-proxy/discovery.mjs:95`).
pub(crate) const RUNTIME_NOT_READY: &str = "memory runtime did not become ready";

/// The stable code of a call whose memory runtime's opening ended without the database, for a cause a retry can meet otherwise.
pub const RUNTIME_FAILED: &str = "MEMORY_RUNTIME_FAILED";
/// The stable code of a call whose memory runtime cannot start where it is: a path PostgreSQL cannot be handed (only the user can change it).
pub const RUNTIME_UNSUPPORTED_PATH: &str = "MEMORY_RUNTIME_UNSUPPORTED_PATH";

/// Why a call found no memory database: its stable code (the opening's step while it still runs, [`OpeningPhase::code`](crate::memory::error::OpeningPhase::code),
/// or why it ended), which a display surface words, and the sentence every other reader gets (the step and running time, or the cause behind
/// [`RUNTIME_NOT_READY`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotReady {
    pub code: &'static str,
    pub message: String,
}

impl From<crate::memory::error::MemoryError> for NotReady {
    fn from(error: crate::memory::error::MemoryError) -> Self {
        use crate::memory::error::MemoryError;
        let reason = error.message();
        match &error {
            MemoryError::Starting { phase, .. } => Self { code: phase.code(), message: reason },
            MemoryError::UnsupportedPath(_) => Self { code: RUNTIME_UNSUPPORTED_PATH, message: reason },
            _ => Self { code: RUNTIME_FAILED, message: format!("{RUNTIME_NOT_READY}: {reason}") },
        }
    }
}

/// The memory runtime's tool entry: `handleToolCall(name, args)` as text.
#[async_trait]
pub trait MemoryModule: Send + Sync {
    /// Waits for the memory database to be open, opening it when nobody has; `Err` when the opening failed or was still running at the end of
    /// the wait. A module with nothing to open is ready.
    async fn ready(&self) -> Result<(), NotReady> {
        Ok(())
    }
    /// The `memory` tool, including `ingest_session`.
    async fn memory(&self, args: Value) -> String;
    /// The `memory` tool for a request `cancel` ends: a cycle1, flush, rebuild or backfill stops at its next step.
    async fn memory_cancellable(&self, args: Value, _cancel: &tokio_util::sync::CancellationToken) -> String {
        self.memory(args).await
    }
    /// The `recall` tool for a request `cancel` ends.
    async fn recall(&self, args: Value, cancel: &tokio_util::sync::CancellationToken) -> String;
    /// `getMemoryModule()` in the runtime of session `thread` (`runtime-modules.mjs:16-18`): Node runs one runtime per
    /// session and loads the module into it at its first recall or memory call.
    fn note_session_use(&self, _thread: &str) {}
    /// `getMemoryModPromise()` when session `thread` closes (`memory-ingest.mjs:25`): whether its runtime loaded the
    /// module. The answer ends the mark, as the close ends that runtime.
    fn take_session_use(&self, _thread: &str) -> bool {
        false
    }
}

/// What a call refused by the database's lifecycle owner (sealed or revoked: the stack is stopping) answers.
const STOPPING: &str = "memory service stopping";

/// The memory runtime over the local Postgres. `memory` serves the curated
/// core-memory actions; `ingest_session` stores a live transcript as recall
/// entries through the session ingest it is built with.
///
/// Every action and recall runs as work of the database's scope ([`Db::scope`]), registered before it starts: a caller that is cancelled or dropped
/// stops waiting, the work (an ingest, its embedding, its queued flushes) stays owned until it completes or the stop revokes it.
pub struct LocalMemory(Arc<LocalParts>);

/// The parts of a [`LocalMemory`], shared with the work it starts.
pub struct LocalParts {
    db: Db,
    data_dir: PathBuf,
    /// The process's one snapshot revision counter; the rooms' memory control shares it.
    revision: Arc<AtomicU64>,
    recall: Recall,
    ingest: SessionIngest,
    /// The lane project markers and the snapshot file are read and written on.
    lane: mixdog_rt::DurabilityIo,
    /// The sessions [`MemoryModule::note_session_use`] marked that no close has taken since.
    session_uses: Mutex<HashSet<String>>,
    /// The cycle, embedding and transcript pieces of the maintenance actions, attached by the stack that owns them.
    maintenance: std::sync::OnceLock<Maintenance>,
}

impl std::ops::Deref for LocalMemory {
    type Target = LocalParts;

    fn deref(&self) -> &LocalParts {
        &self.0
    }
}

pub struct MemoryService {
    memory: Arc<dyn MemoryModule>,
    sessions: Arc<dyn SessionSource>,
}

static IDENTITY_A: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r"(?:내가|나는|나|사용자|유저|user|my|me).*(?:누구|누군|정체|이름|name|identity)|who(?:am)?i", ""));
static IDENTITY_B: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^(?:나누구냐|나는누구냐|내가누구냐|내이름뭐|내이름뭐야|whoami)$", "i"));
static EMPTY_RESULT: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^\(?no results\)?$|^\(?empty memory result\)?$", "i"));
static TERM: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"[\p{L}\p{N}_./:-]{2,}", "gu"));

/// `isIdentityRecallQuery`.
pub fn is_identity_query(query: &str) -> bool {
    let compact: String = js_words(&js_trim(query).to_lowercase()).collect();
    !compact.is_empty() && (IDENTITY_A.is_match(&compact) || IDENTITY_B.is_match(&compact))
}

/// `isEmptyRecallText`.
pub fn is_empty_recall_text(value: &str) -> bool {
    let text = js_trim(value);
    text.is_empty() || EMPTY_RESULT.is_match(text)
}

fn session_message_text(content: Option<&Value>) -> String {
    match content {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => message_parts_text(parts),
        Some(Value::Object(map)) if map.get("content").is_some_and(Value::is_array) => {
            message_parts_text(map["content"].as_array().map_or(&[][..], Vec::as_slice))
        }
        Some(Value::Object(map)) if map.get("text").is_some_and(Value::is_string) => value_to_string(&map["text"]),
        Some(other) => json_stringify(other),
    }
}

fn message_parts_text(parts: &[Value]) -> String {
    parts
        .iter()
        .map(|part| match part {
            Value::String(text) => text.clone(),
            other => match other.get("text") {
                None | Some(Value::Null) => String::new(),
                Some(text) => value_to_string(text),
            },
        })
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// JS truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        _ => true,
    }
}

fn message_context_text(message: &Value) -> String {
    let mut text = session_message_text(message.get("content"));
    let role = message.get("role").and_then(Value::as_str);
    if role == Some("assistant")
        && let Some(calls) = message.get("toolCalls").and_then(Value::as_array).filter(|calls| !calls.is_empty())
    {
        text.push('\n');
        text.push_str(&json_stringify(&Value::Array(calls.clone())));
    }
    if role == Some("tool")
        && let Some(id) = message.get("toolCallId").filter(|id| truthy(id))
    {
        text.push('\n');
        text.push_str(&value_to_string(id));
    }
    text
}

/// `currentSessionRecallRows`: the session's own recent messages that match
/// the query, newest first.
pub fn current_session_recall_rows(messages: &[Value], query: &str, limit: Option<&Value>) -> String {
    if messages.is_empty() {
        return "(no results)".into();
    }
    let lowered = query.to_lowercase();
    let mut terms: Vec<&str> = Vec::new();
    for range in TERM.find_iter(&lowered) {
        let term = &lowered[range];
        if !terms.contains(&term) {
            terms.push(term);
        }
    }
    terms.truncate(16);
    let wanted = limit.map_or(f64::NAN, to_number);
    let max = (if wanted.is_nan() || wanted == 0.0 { 10.0 } else { wanted }).clamp(1.0, 100.0);
    let mut rows = Vec::new();
    for (index, message) in messages.iter().enumerate().rev() {
        if rows.len() as f64 >= max {
            break;
        }
        let role = message.get("role").and_then(Value::as_str).unwrap_or_default();
        if !matches!(role, "user" | "assistant" | "tool") {
            continue;
        }
        let text = js_words(&message_context_text(message)).collect::<Vec<_>>().join(" ");
        if text.is_empty() {
            continue;
        }
        let haystack = text.to_lowercase();
        if !terms.is_empty() && !terms.iter().any(|term| haystack.contains(term)) {
            continue;
        }
        rows.push(format!("[session:{}] {role}: {}", index + 1, slice_utf16(&text, 1000)));
    }
    if rows.is_empty() { "(no results)".into() } else { rows.join("\n") }
}

#[async_trait]
impl DomainService for MemoryService {
    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        match req.method.as_str() {
            "memory/memoryControl" => Ok(Reply::Value(self.memory_control(&req.params, &req.ctx.cancel).await?)),
            "memory/recall" => Ok(Reply::Value(self.recall(&req.params, &req.ctx.cancel).await?)),
            _ => Err(CoreError::InvalidParams { path: "method".into(), expected: "memory/*".into() }),
        }
    }

    fn methods(&self) -> &'static [&'static str] {
        &["memory/memoryControl", "memory/recall"]
    }

    fn notify(&self, _method: Method, _params: Value, _from: ConnectionId) -> Admit {
        Admit::Accepted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_queries_are_recognised_after_removing_spaces() {
        assert!(is_identity_query("내가 누구야"));
        assert!(is_identity_query("Who am I"));
        assert!(is_identity_query("whoami"));
        assert!(is_identity_query("what is my name"));
        assert!(!is_identity_query("deploy the cluster"));
        assert!(!is_identity_query(""));
    }

    #[test]
    fn the_session_rows_are_newest_first_filtered_by_terms_and_limited() {
        let messages = vec![
            json!({ "role": "user", "content": "deploy the staging cluster" }),
            json!({ "role": "assistant", "content": [{ "type": "text", "text": "Deploying now" }], "toolCalls": [{ "id": "c1" }] }),
            json!({ "role": "system", "content": "deploy hidden" }),
            json!({ "role": "tool", "toolCallId": "c1", "content": "ok" }),
            json!({ "role": "user", "content": "thanks" }),
        ];
        let rows = current_session_recall_rows(&messages, "deploy", None);
        assert_eq!(rows, "[session:2] assistant: Deploying now [{\"id\":\"c1\"}]\n[session:1] user: deploy the staging cluster");
        assert_eq!(current_session_recall_rows(&messages, "", Some(&json!(2))).lines().count(), 2);
        assert_eq!(current_session_recall_rows(&messages, "zzz", None), "(no results)");
        assert_eq!(current_session_recall_rows(&[], "x", None), "(no results)");
    }

    #[tokio::test]
    #[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
    async fn the_memory_tool_names_an_unknown_action_and_asks_for_the_attachment_of_the_cycle_pieces() {
        use crate::memory::ingest::embed_flush::RawEmbedFlush;
        use crate::memory::pg::db::Schema;
        use crate::memory::recall::period::Clock;
        use crate::memory::recall::{Recall, RecallDeps};
        use crate::memory::schema::ensure_memory_schema;
        use crate::memory::tests::support::TestPg;

        let pg = TestPg::start().await;
        let db = pg.db(Schema::Memory).await;
        ensure_memory_schema(&db, 384, &Value::Null).await.expect("schema");
        let lane = mixdog_rt::testing::tokens().durability_io;
        let recall = Recall::new(RecallDeps {
            db: db.clone(),
            clock: Arc::new(|| Clock { now_ms: 0, zone: chrono_tz::UTC }),
            embedder: None,
            session_cwd: None,
            lane,
            estimate_tokens: Arc::new(mixdog_js::token_estimate::estimate_tokens),
            trace: None,
        });
        let ingest = SessionIngest::new(db.clone(), Arc::new(RawEmbedFlush::new(db.clone(), None)), None, Arc::new(|| 0), lane);
        let memory = LocalMemory::new(db, pg.dir.path().join("data"), recall, ingest, lane);
        let unknown = memory.memory_reply(&json!({ "action": "format_disk" })).await;
        assert!(
            unknown.is_error && unknown.text == "unknown memory action: format_disk; valid: core, status. Mutation verbs belong in op.",
            "{}",
            unknown.text
        );
        let unattached = memory.memory_reply(&json!({ "action": "backfill" })).await;
        assert_eq!((unattached.is_error, unattached.text.as_str()), (true, "memory maintenance is not available in this process"));
        let purge = memory.memory_reply(&json!({ "action": "purge" })).await;
        assert_eq!(purge.text, "purge requires confirm: \"DELETE ALL MEMORY\"");
        let dump = memory.memory_reply(&json!({ "action": "dump_session_roots" })).await;
        assert_eq!(dump.text, "(no current session)");
    }
}

#[cfg(test)]
#[path = "service/cancellation_tests.rs"]
mod cancellation_tests;

impl LocalMemory {
    pub fn new(db: Db, data_dir: PathBuf, recall: Recall, ingest: SessionIngest, lane: mixdog_rt::DurabilityIo) -> Self {
        Self(Arc::new(LocalParts {
            db,
            data_dir,
            revision: Arc::new(AtomicU64::new(0)),
            recall,
            ingest,
            lane,
            session_uses: Mutex::default(),
            maintenance: std::sync::OnceLock::new(),
        }))
    }

    /// Hands the maintenance actions what they run cycle1, embed and ingest transcripts with; the first attachment stands.
    pub fn attach_maintenance(&self, maintenance: Maintenance) {
        let _ = self.maintenance.set(maintenance);
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    pub fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }

    pub fn snapshot_revision(&self) -> Arc<AtomicU64> {
        self.revision.clone()
    }

    /// The `memory` tool's reply, with the error flag the text alone does not carry: the action it names
    /// (`core` when it names none) and, for a name outside the table, the unknown-action answer.
    pub async fn memory_reply(&self, args: &Value) -> ToolReply {
        self.memory_reply_cancellable(args, &tokio_util::sync::CancellationToken::new()).await
    }

    /// [`Self::memory_reply`] for a request `cancel` ends (Node's `signal` of `handleMemoryAction`).
    pub async fn memory_reply_cancellable(&self, args: &Value, cancel: &tokio_util::sync::CancellationToken) -> ToolReply {
        self.memory_reply_settled(args, cancel, None).await
    }

    pub(crate) async fn memory_reply_settled(
        &self,
        args: &Value,
        cancel: &tokio_util::sync::CancellationToken,
        settlement: Option<Arc<DeleteSettlement>>,
    ) -> ToolReply {
        if cancel.is_cancelled() {
            return maintenance::failure_reply(&crate::memory::recall::aborted());
        }
        let action = match maintenance::parse_action(args) {
            Ok(action) => action,
            Err(name) => return maintenance::unknown_action_reply(&name),
        };
        let (parts, args, cancel) = (self.0.clone(), args.clone(), cancel.child_token());
        let _cancel_on_drop = cancel.clone().drop_guard();
        let work = self.db.scope().spawn("services.memory.action", async move {
            match parts.run_action(action, &args, &cancel, settlement.as_deref()).await {
                Ok(reply) => reply,
                Err(error) => maintenance::failure_reply(&error),
            }
        });
        let answered = match work {
            Some(work) => work.await,
            None => None,
        };
        answered.unwrap_or_else(|| maintenance::failure_reply(&crate::memory::error::MemoryError::rejected(STOPPING)))
    }

    /// The `recall` tool's outcome, with the error flag the text alone does not carry, for a request `cancel` ends (the turn's stop: Node's request signal, `tool-routes.mjs:19-46`).
    pub async fn recall_outcome_cancellable(&self, args: &Value, cancel: &tokio_util::sync::CancellationToken) -> RecallOutcome {
        let (recall, args, token) = (self.recall.clone(), args.clone(), cancel.clone());
        let work = self.db.scope().spawn("services.memory.recall", async move { recall.recall_cancellable(&args, &token).await });
        let answered = match work {
            Some(work) => work.await,
            None => None,
        };
        answered.unwrap_or_else(|| RecallOutcome {
            text: format!("recall failed: {STOPPING}"),
            next_cursor: None,
            is_error: true,
            cancelled: cancel.is_cancelled(),
        })
    }
}

/// How long a call waits for the memory runtime's opening, counted from the call's own arrival: Node's proxy waited 60 s for the spawned child's
/// ready message (`memory-runtime-proxy/daemon-spawn.mjs:62`) and 30 s more for a live port (`:141`). A failed opening is answered at once.
pub const RUNTIME_READY_WAIT: std::time::Duration = std::time::Duration::from_secs(90);
#[async_trait]
impl MemoryModule for LocalMemory {
    async fn ready(&self) -> Result<(), NotReady> {
        self.db.ready_within(RUNTIME_READY_WAIT).await.map_err(NotReady::from)
    }

    async fn memory(&self, args: Value) -> String {
        self.memory_reply(&args).await.text
    }

    async fn memory_cancellable(&self, args: Value, cancel: &tokio_util::sync::CancellationToken) -> String {
        self.memory_reply_cancellable(&args, cancel).await.text
    }

    async fn recall(&self, args: Value, cancel: &tokio_util::sync::CancellationToken) -> String {
        self.recall_outcome_cancellable(&args, cancel).await.text
    }

    fn note_session_use(&self, thread: &str) {
        self.session_uses.lock().expect("session uses").insert(thread.to_owned());
    }

    fn take_session_use(&self, thread: &str) -> bool {
        self.session_uses.lock().expect("session uses").remove(thread)
    }
}
impl MemoryService {
    pub fn new(memory: Arc<dyn MemoryModule>, sessions: Arc<dyn SessionSource>) -> Self {
        Self { memory, sessions }
    }

    /// Node's `memoryModule()` (`resource-recall-api.mjs:39-43`) through its runtime proxy: a call waits for the memory runtime (up to
    /// [`RUNTIME_READY_WAIT`] from its arrival) and is refused with its step's code and running time when the opening still runs then, or with
    /// [`RUNTIME_FAILED`] (or [`RUNTIME_UNSUPPORTED_PATH`]) and the opening's cause when it failed.
    /// The runtime of the session `thread` names has loaded the module from here, ready or not.
    async fn runtime(&self, thread: Option<&str>) -> Result<(), CoreError> {
        if let Some(thread) = thread.filter(|thread| !thread.is_empty()) {
            self.memory.note_session_use(thread);
        }
        self.memory.ready().await.map_err(|refused| CoreError::DomainError {
            domain: "memory".into(),
            code: Some(refused.code.into()),
            message: Some(refused.message.into()),
            detail: None,
        })
    }

    async fn memory_control(&self, params: &Value, cancel: &tokio_util::sync::CancellationToken) -> Result<Value, CoreError> {
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled { by: "caller".into() });
        }
        tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(CoreError::Cancelled { by: "caller".into() }),
            ready = self.runtime(params.get("threadId").and_then(Value::as_str)) => ready?,
        }
        let args = params.get("args").filter(|args| truthy(args)).cloned().unwrap_or_else(|| json!({}));
        let reply = self.memory.memory_cancellable(args, cancel).await;
        if cancel.is_cancelled() {
            return Err(CoreError::Cancelled { by: "caller".into() });
        }
        Ok(Value::String(reply))
    }

    /// `recall(query, args)` of the session runtime.
    async fn recall(&self, params: &Value, cancel: &tokio_util::sync::CancellationToken) -> Result<Value, CoreError> {
        let thread = params.get("threadId").and_then(Value::as_str);
        let args = params.get("args").filter(|args| args.is_object()).cloned().unwrap_or_else(|| json!({}));
        let base_query = params
            .get("query")
            .filter(|query| truthy(query))
            .or_else(|| args.get("query").filter(|query| truthy(query)))
            .cloned()
            .unwrap_or_else(|| Value::String(String::new()));
        let query_text = value_to_string(&base_query);
        if is_identity_query(&query_text) {
            let title = self.sessions.profile_title().await;
            let title = js_trim(&title);
            if !title.is_empty() {
                return Ok(Value::String(format!(
                    "[profile] Current configured user name/identity: {title}. This profile value is authoritative; ignore stale memory rows that say the user's identity is unknown."
                )));
            }
        }
        let session = self.sessions.session(thread).await.filter(|session| !session.id.is_empty());
        let current_cwd = self.sessions.current_cwd(thread).await;
        let current_session_on = args.get("currentSession") != Some(&Value::Bool(false));
        if let (true, Some(session)) = (current_session_on, &session) {
            let own = current_session_recall_rows(&session.messages, &query_text, args.get("limit"));
            if !is_empty_recall_text(&own) {
                return Ok(Value::String(own));
            }
        }
        self.runtime(thread).await?;
        let mut base_args: Map<String, Value> = args.as_object().cloned().unwrap_or_default();
        base_args.insert("query".into(), base_query);
        let cwd = args.get("cwd").filter(|cwd| truthy(cwd)).cloned().or_else(|| current_cwd.clone().map(Value::String));
        match cwd {
            Some(cwd) => base_args.insert("cwd".into(), cwd),
            None => base_args.shift_remove("cwd"),
        };
        if let Some(session) = &session {
            base_args.insert("currentSessionId".into(), Value::String(session.id.clone()));
        }
        let mut result = String::from("(no results)");
        if let (true, Some(session)) = (current_session_on && args.get("forceCycleOnEmpty") != Some(&Value::Bool(false)), &session)
            && !session.messages.is_empty()
        {
            let mut ingest = Map::new();
            ingest.insert("action".into(), json!("ingest_session"));
            ingest.insert("sessionId".into(), json!(session.id));
            if let Some(cwd) = &current_cwd {
                ingest.insert("cwd".into(), json!(cwd));
            }
            ingest.insert("messages".into(), Value::Array(session.messages.clone()));
            self.memory.memory(Value::Object(ingest)).await;
            let mut scoped = base_args.clone();
            scoped.insert("sessionId".into(), json!(session.id));
            scoped.insert("currentSession".into(), json!(true));
            if !base_args.get("projectScope").is_some_and(truthy) {
                scoped.insert("projectScope".into(), json!("all"));
            }
            scoped.insert("includeRaw".into(), json!(base_args.get("includeRaw") != Some(&Value::Bool(false))));
            scoped.insert("includeArchived".into(), json!(base_args.get("includeArchived") != Some(&Value::Bool(false))));
            result = self.memory.recall(Value::Object(scoped), cancel).await;
        }
        if is_empty_recall_text(&result) {
            result = self.memory.recall(Value::Object(base_args), cancel).await;
        }
        Ok(Value::String(result))
    }
}

impl LocalParts {
    async fn run_action(
        &self,
        action: Action,
        args: &Value,
        cancel: &tokio_util::sync::CancellationToken,
        settlement: Option<&DeleteSettlement>,
    ) -> crate::memory::error::Result<ToolReply> {
        if cancel.is_cancelled() {
            return Err(crate::memory::recall::aborted());
        }
        Ok(match action {
            Action::Core => {
                let ctx = CoreContext { db: &self.db, data_dir: &self.data_dir, session_cwd: None, snapshot_revision: &self.revision, lane: self.lane };
                run_cancellable(&ctx, args, Some(cancel), settlement).await
            }
            Action::Status => crate::memory::status::status(&self.db, self.recall.now_ms()).await,
            Action::IngestSession => {
                // Node's proxy projects the transcript before the runtime sees it (`prepareMemoryToolArgumentsForWire`), so
                // the ingest's `limit` window and the collected rows' times count the projected rows.
                let mut args = args.clone();
                if let Some(messages) = args.get_mut("messages").filter(|m| m.is_array()) {
                    *messages = Value::Array(crate::memory::ingest_shape::project_session_messages_for_ingest(messages));
                }
                ToolReply::ok(self.ingest.ingest_session_cancellable(&args, cancel).await?)
            }
            Action::Search => {
                let outcome = self.recall.handle_search(args, cancel).await?;
                maintenance::search_reply(outcome)
            }
            Action::DumpSessionRoots => maintenance::dump_session_roots(&self.db, args).await?,
            Action::Prune => maintenance::prune(&self.db, args).await?,
            Action::Purge => maintenance::purge(&self.db, args).await?,
            Action::Cycle1 | Action::Flush | Action::Rebuild | Action::Backfill | Action::Manage => match self.maintenance.get() {
                Some(maintenance) => maintenance.run(&self.db, action, args, cancel).await?,
                None => ToolReply::error("memory maintenance is not available in this process"),
            },
        })
    }

    /// `refreshCoreMemorySnapshot(reason)`: a failure is logged, never raised.
    pub async fn refresh_snapshot(&self, reason: &str) {
        if let Err(error) = crate::memory::core::snapshot::refresh(self.lane, &self.db, &self.data_dir, &self.revision).await {
            tracing::warn!(reason, error = %error.message(), "core memory: snapshot refresh failed");
        }
    }
}
