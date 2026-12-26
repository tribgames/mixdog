//! The session's turn operations: the configure actions of the session object that act on one
//! thread's turn state (`thread/pushNotice`, `thread/clearSessionChangeHistory`,
//! `thread/compact/start`, `turn/retryFailed`, `thread/askSide`, `thread/cancelSide`,
//! `thread/agentControl`, `thread/inheritancePreflight`, `thread/stageAttachmentOriginal`,
//! `thread/resizeImage`). Each answers the action's own value, as the session action lane
//! (`session-action.mjs`) returns it as `value`.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::CoreError;
use mixdog_core_api::ids::ThreadId;
use mixdog_rt::CancellationToken;
use serde_json::Value;

/// The header a compaction commit writes with it (`compactionRecord` and what follows): computed on
/// the actor from the thread's header as it stands and the rows a finished turn appended since the
/// snapshot (`appendedSinceSnapshot`), written in the record that counts the compaction, so it
/// states the new `compaction.compactCount` itself.
pub type CompactionHeader =
    Box<dyn FnOnce(&mixdog_store::schema::record::Header, &[(mixdog_core_api::ids::ItemId, Value)]) -> mixdog_store::schema::record::HeaderChange + Send>;

/// What committing a manual compaction's result came to (`commitSessionCompaction`).
#[derive(Debug, PartialEq, Eq)]
pub enum CompactionCommit {
    /// The compacted context is durable (rows a finished turn appended meanwhile follow it).
    Applied,
    /// A turn runs or began since the plan, or the context no longer starts with what was
    /// compacted (rewound, cleared, replaced): nothing was applied and the conversation is as it was
    /// (`compact: the conversation changed while compacting; compaction not applied, run it again`).
    Moved,
}

/// One incarnation of a loaded session, as a session call addressed it when it began (`entryForSession`'s entry): it keeps
/// meaning that runtime however the thread is reloaded after. Holds the actor's inbox weakly, so a call in flight never keeps
/// a session that unloads alive.
pub struct SessionIncarnation {
    cell: Arc<super::control::ControlCell>,
    inbox: tokio::sync::mpsc::WeakSender<super::actor::Inbox>,
}

impl SessionIncarnation {
    /// Whether this runtime ended (closed, deleted, unloaded or stopped): Node's `entry.disposed`.
    pub fn disposed(&self) -> bool {
        self.cell.closed.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// `pushNotice(text, tone)` of this runtime (no `transcript` option): a toast of the session, published to its clients when
    /// this returns (after any earlier record the session still holds unacknowledged). Posting to a runtime that ended is
    /// accepted and shown to no one, as Node's posting to a disposed runtime's state is. The error is the cause that dropped
    /// the toast from a live runtime: its record was not stored, or the actor stopped without ending the runtime.
    pub async fn push_toast(&self, text: &str, tone: &str) -> Result<(), String> {
        self.push_toast_with(text, tone, None).await
    }

    pub async fn push_coded_toast(&self, text: &str, tone: &str, notice: mixdog_agent::env::NoticePayload) -> Result<(), String> {
        self.push_toast_with(text, tone, Some(notice)).await
    }

    async fn push_toast_with(&self, text: &str, tone: &str, notice: Option<mixdog_agent::env::NoticePayload>) -> Result<(), String> {
        let Some(inbox) = self.inbox.upgrade() else { return self.ended("the session stopped before the notice was posted") };
        let (tx, rx) = tokio::sync::oneshot::channel();
        if inbox.send(super::actor::Inbox::PushToast { text: text.to_owned(), tone: tone.to_owned(), notice, tx }).await.is_err() {
            return self.ended("the session stopped before the notice was posted");
        }
        match rx.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(error)) => Err(error.to_string()),
            Err(_) => self.ended("the session stopped before the notice was published"),
        }
    }

    /// A post that found its actor gone: no error when the runtime is disposed (the actor releases its slot, closing the cell,
    /// before anything else it holds is dropped: `SessionActor::slot`).
    fn ended(&self, cause: &str) -> Result<(), String> {
        if self.disposed() { Ok(()) } else { Err(cause.to_owned()) }
    }
}

#[async_trait]
impl mixdog_mcp::mcp_service::Incarnation for SessionIncarnation {
    async fn toast(&self, text: &str, tone: &str) -> Result<(), String> {
        self.push_toast(text, tone).await
    }

    async fn coded_toast(&self, text: &str, tone: &str, notice: mixdog_agent::env::NoticePayload) -> Result<(), String> {
        self.push_coded_toast(text, tone, notice).await
    }

    fn disposed(&self) -> bool {
        SessionIncarnation::disposed(self)
    }
}

impl mixdog_mcp::mcp_service::SessionToasts for super::SessionDirectory {
    /// Node's `isClosed()` of the session service: the directory's shutdown began ([`super::SessionDirectory::shutdown_for`]).
    fn closed(&self) -> bool {
        self.is_closed()
    }

    fn incarnation(&self, thread: &str) -> Option<Arc<dyn mixdog_mcp::mcp_service::Incarnation>> {
        self.hosting(&ThreadId::from(thread)).map(|incarnation| Arc::new(incarnation) as Arc<dyn mixdog_mcp::mcp_service::Incarnation>)
    }
}

impl super::SessionDirectory {
    /// The incarnation of `thread` a session call addressed now; `None` for a thread no loaded session hosts (a cold session
    /// is not disposed: Node reopens it).
    pub fn hosting(&self, thread: &ThreadId) -> Option<SessionIncarnation> {
        let handle = self.handle(thread)?;
        (!handle.cell.closed.load(std::sync::atomic::Ordering::SeqCst))
            .then(|| SessionIncarnation { cell: handle.cell.clone(), inbox: handle.inbox.downgrade() })
    }

    /// Commits `compaction`, planned on the model context whose item ids are `snapshot`, to
    /// `thread`. Opens the thread as `loadSession` does. `header` is what the commit sets in the
    /// thread's header with the compaction; `None` writes none (the pre-send pass's telemetry counts it).
    pub async fn commit_compaction(
        &self,
        thread: &ThreadId,
        snapshot: Vec<mixdog_core_api::ids::ItemId>,
        compaction: super::run::Compaction,
        header: Option<CompactionHeader>,
    ) -> Result<CompactionCommit, CoreError> {
        self.commit_compaction_unless_aborted(thread, snapshot, compaction, header, None).await
    }

    /// [`Self::commit_compaction`] of a compaction run under `cancel`: refused (`Moved`) once `cancel` is aborted, as the
    /// actor decides the commit.
    pub async fn commit_compaction_unless_aborted(
        &self,
        thread: &ThreadId,
        snapshot: Vec<mixdog_core_api::ids::ItemId>,
        compaction: super::run::Compaction,
        header: Option<CompactionHeader>,
        cancel: Option<mixdog_agent::cancel::Cancel>,
    ) -> Result<CompactionCommit, CoreError> {
        let ctx = mixdog_core_api::call::CallContext::internal("compaction");
        let handle = self.open_handle(thread, &ctx).await?;
        let (tx, rx) = tokio::sync::oneshot::channel();
        handle
            .inbox
            .send(super::actor::Inbox::CommitCompaction { snapshot, compaction, header, cancel, tx })
            .await
            .map_err(|_| CoreError::Internal { incident_id: "compaction-closed".into() })?;
        rx.await.map_err(|_| CoreError::Internal { incident_id: "compaction-dropped".into() })?
    }
}

/// The methods the thread's actor serves itself: they read or change what only the actor owns
/// (its busy state, its live rows, its queue).
pub(super) fn is_actor_method(method: &str) -> bool {
    matches!(
        method,
        "thread/pushNotice"
            | "thread/rememberPromptHistory"
            | "thread/clearSessionChangeHistory"
            | "thread/askSide"
            | "thread/cancelSide"
            | "thread/compact/start"
            | "thread/compact/schedule"
            | "turn/retryFailed"
    )
}

/// `SIDE_QUESTION_NO_REQUEST`.
pub const SIDE_QUESTION_NO_REQUEST: &str = "Send a message first, then try /btw.";
/// `SIDE_QUESTION_TOOL_ATTEMPT`.
pub const SIDE_QUESTION_TOOL_ATTEMPT: &str = "The model tried to use a tool instead of answering. A side question cannot run tools; try asking it differently.";
const SIDE_QUESTION_EMPTY_ANSWER: &str = "The model returned no answer.";
/// The abort reason of a canceled side question (`cancelSideQuestion`).
pub const SIDE_QUESTION_CANCELED: &str = "Side question canceled.";
/// The answer a fork gives each tool call of the saved reply (`SIDE_QUESTION_TOOL_STUB`): the
/// calls run in the main session; the fork only needs each answered so the request stays valid.
pub const SIDE_QUESTION_TOOL_STUB: &str = "This tool call belongs to the main task and is handled there; its result is not part of this side question.";

/// What a side-question send ended with, other than an answer.
#[derive(Debug, PartialEq)]
pub enum SideFailure {
    /// The run's token was cancelled (`cancelSideQuestion`, or a newer question replaced it).
    Aborted,
    /// The provider's error text.
    Failed(String),
}

/// The reply of the forked request (`response` of `provider.send`).
pub struct SideReply {
    pub content: String,
    pub tool_call: bool,
}

/// The side question in flight of a session (`beginSideQuestion`): dropping it ends the run
/// (`run.end()`), and the token is cancelled by `cancel` or a newer `begin`.
pub struct SideRun {
    pub cancel: CancellationToken,
    pub end: Box<dyn Send + Sync>,
}

/// Why a session's saved side request goes, and with it what becomes of the session's cache warm. Two things are decided
/// apart: the chain (the timer in memory) ends with every end but an unload; the touch (the durable record the restart
/// re-arm reads) goes only where the request it describes can no longer be the session's next one or the session is gone
/// for good: a rewrite, a route change, a tombstone (a delete purges it). A detach keeps it: the record stays resumable,
/// and the restart re-arm decides from the stored session.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SideEnd {
    /// The transcript it carried is gone (a clear, a rewind, a compaction): a later question waits for the next request.
    Transcript,
    /// The session moved to another route: the cached prefix is the old route's.
    Route,
    /// The session was closed and its record stays resumable (the shutdown's, a context switch's, an owner's or an agent
    /// close): the question in flight is aborted too.
    Detach,
    /// The session was closed for good (a tombstone), loaded or not: the question in flight is aborted too.
    Tombstone,
    /// The session left memory and stays open: the question in flight is aborted too.
    Unload,
}

/// The side-question store as the session reads it: the latest provider request the loop sent
/// (`side-question-store.mjs`) and the fork that sends a question on it. The composition backs it
/// with the run host's one `SideQuestionStore`, shared with the loop's send path.
#[async_trait]
pub trait SideQuestions: Send + Sync {
    /// `sideQuestionRequest(sessionId) || nextMainRequest(sessionId)` is not null.
    async fn has_request(&self, thread: &ThreadId) -> bool;
    /// `beginSideQuestion`: aborts the session's question still in flight.
    fn begin(&self, thread: &ThreadId) -> SideRun;
    /// A run for a question that takes nobody's place: `None` while the session has one in flight.
    fn begin_free(&self, thread: &ThreadId) -> Option<SideRun>;
    /// `cancelSideQuestion`: whether a question was in flight.
    fn cancel(&self, thread: &ThreadId) -> bool;
    /// `forgetSideQuestion(sessionId, { cancel })` for `end` ([`SideEnd`]: what of the session's cache warm ends with it).
    fn forget(&self, thread: &ThreadId, end: SideEnd);
    /// Sends the fork of the session's request (`buildForkedRequest`) with `prompt` as its last
    /// user message and `tool_stub` answering each tool call of the saved reply, on its own
    /// transport scope, one provider call, no tools executed; logs the usage as `side-question`. `idle`: no turn or
    /// compaction of the session is running, so a cold transcript may be compacted before the question is asked.
    async fn send(&self, thread: &ThreadId, prompt: &str, tool_stub: &str, idle: bool, cancel: &CancellationToken) -> Result<SideReply, SideFailure>;
    /// Sends a background fork strictly on a settled, uncompacted, still-warm saved snapshot without rebuilding or compacting.
    async fn send_background(&self, thread: &ThreadId, prompt: &str, tool_stub: &str, cancel: &CancellationToken) -> Result<SideReply, SideFailure> {
        self.send(thread, prompt, tool_stub, false, cancel).await
    }
    /// Why the session takes no side question at all, in words for the user; `None` for a session that takes one.
    /// A session whose turns an external agent runs takes none: the question forks the session's own request, and
    /// the conversation such a session would fork is in the agent's session, which is not Mixdog's to copy.
    async fn refusal(&self, _thread: &ThreadId) -> Option<String> {
        None
    }
    /// Whether the session's saved request supports prompt caching for a background side question.
    fn background_cache_eligible(&self, _thread: &ThreadId) -> bool {
        true
    }
}

pub struct OffloadCopies {
    /// The stored transcripts of the copies of a session's conversation in other sessions (`offloadCopies`), serialized
    /// as `JSON.stringify` writes them: awaited by a prune only once an old sidecar the session itself does not keep
    /// remains. `None` (one cannot be read) deletes nothing.
    pub read: futures::future::BoxFuture<'static, Option<String>>,
    /// Runs each delete.
    pub delete: mixdog_core_run::run_host::artifact::DeleteGuard,
}

/// The manual compaction of a session, as `session-ops.mjs` `compact` drives it: the host owns
/// the compaction engine (`compactSessionMessages`) and the session's hooks, the session's actor
/// owns the turn guard and the Goal reminder the compaction re-marks.
#[async_trait]
pub trait ManualCompaction: Send + Sync {
    /// `mgr.compactSessionMessages(id, { requireReduction, onStageChange })`: the PreCompact hook
    /// (`trigger`) runs once the manager's savings gate passes, best-effort. `None` is Node's
    /// `null` (no session, or nothing to report); a `skipped` result is returned as is.
    ///
    /// `cancel` is the session's abort signal (`getSessionAbortSignal`): the pass ends with its text when it fires.
    /// `summarize`: a user's own compaction, which summarizes the conversation whatever its size.
    async fn compact(
        &self,
        thread: &ThreadId,
        trigger: &str,
        require_reduction: bool,
        summarize: bool,
        cancel: &mixdog_agent::cancel::Cancel,
    ) -> Result<Option<Value>, CoreError>;
    /// `compactConversationForHeir` (`inheritance.mjs`): `rows`, the conversation of `source` the carry measured (its committed
    /// turns as bound to the heir's prefix, `carrySource`, after the source's system blocks), compacted to fit `budget_tokens`
    /// by the source's compactor, on a copy - nothing of the source is touched. `summarize` (an explicitly chosen compacted
    /// carry) summarizes whatever the size. `copy_to`: the heir, whose tool-result folder takes what the compaction archives, and
    /// its provider. The rows of the result, system blocks included; `None` when the compaction yields no conversation.
    async fn compact_for_heir(
        &self,
        source: &ThreadId,
        rows: &[Value],
        budget_tokens: u64,
        summarize: bool,
        copy_to: Option<(&ThreadId, &str)>,
    ) -> Result<Option<Vec<Value>>, CoreError>;
    /// `session.postCompactHook({ trigger })`, best-effort.
    async fn post_compact(&self, thread: &ThreadId, trigger: &str);
    /// `pruneOffloadSession`'s listing, after a committed compaction: the session's tool-result sidecars old
    /// enough to be pruned; none when there are none.
    async fn offload_candidates(&self, thread: &ThreadId) -> Vec<std::path::PathBuf>;
    /// The rest of `pruneOffloadSession`, run on the idle session's actor: of `candidates`, the sidecars that
    /// `transcripts` (what the session holds, as `JSON.stringify` writes it) and `copies` no longer reach are deleted,
    /// best-effort.
    async fn prune_offloads(&self, thread: &ThreadId, candidates: Vec<std::path::PathBuf>, transcripts: String, copies: OffloadCopies);
    /// `rearmLateDeferredTools` and `rearmPromptSettingsNotice`: the compaction dropped what the
    /// model was told, so the session tells it again.
    async fn rearm(&self, thread: &ThreadId);
    /// `recoverAgentWorkers()` (`options.recoverAgent`).
    fn recover_workers(&self, thread: &ThreadId);
    /// `invalidateContextStatusCache()`.
    fn invalidate_context_status(&self, thread: &ThreadId);
    /// The meters the thread's context pressure is recorded with (`recordProviderContextBaseline`,
    /// `rememberCompactTelemetry`) for the thread whose header is `header`; `None` when the host has no
    /// meters for it, which records no pressure.
    fn books(&self, thread: &ThreadId, header: &mixdog_store::schema::record::Header) -> Option<Books>;
    /// Reads from the attachment store what pricing `messages` on `provider` needs, into the meters
    /// [`Self::books`] hands out for the thread (`MediaMeter::prepare`): the pressure is metered
    /// synchronously, so its host prepares first.
    async fn prepare_books(&self, thread: &ThreadId, provider: &str, messages: &[mixdog_agent::message::AgentMessage]);
    /// `syncSessionCompaction(session, config)`: the `compaction` record of the thread following the
    /// saved configuration, when it differs from the header's. `install`: the session is being installed
    /// (the one sync that leaves an injected configuration's sessions alone).
    fn synced_compaction(&self, header: &mixdog_store::schema::record::Header, install: bool) -> Option<Value>;
    /// The `providerCacheOpts` the thread's route and agent class derive, when that differs from the header's.
    fn synced_cache_opts(&self, _header: &mixdog_store::schema::record::Header) -> Option<Value> {
        None
    }
    /// When (epoch ms) the idle thread whose header is `header` has its background summary started: shortly before the
    /// cache of its last real request expires. `None`: idle summaries are off (`compaction.idlePrecompute`, the default, or a
    /// bot's chat with the bots' switch off), no forkable request, or a cache that never expires.
    fn idle_prep_at(&self, _thread: &ThreadId, _header: &mixdog_store::schema::record::Header) -> Option<f64> {
        None
    }
    /// Starts the idle thread's background summary on its still-warm cache, held for the auto-clear at the next send;
    /// nothing of the transcript changes. `still_idle` is asked right before the fork starts: a turn that began meanwhile
    /// gets none sent into it.
    async fn prepare_idle(&self, _thread: &ThreadId, _still_idle: &(dyn Fn() -> bool + Send + Sync)) {}
    /// The user came back before the thread's cache expired: a summary written for its auto-clear is let go.
    fn drop_idle_prep(&self, _thread: &ThreadId) {}
    /// The thread's session ended: its background summary is let go (a bot's chat keeps one across an unload), and what it
    /// spent goes to `record` (the usage ledger) now, or as a stopped summary ends, not at a next run that may never come.
    fn close_prep(&self, _thread: &ThreadId, _record: mixdog_agent::compact::prep::SpendRecorder) {}
    /// The configured values the route section carries besides the session's own: `autoClear` (`getAutoClear`), `systemShell`
    /// (`normalizeSystemShellConfig(config.shell)`) and `webSearchRoute` (`webSearchRouteOrDefault(config.webSearchRoute)`), for
    /// the thread whose header is `header`.
    fn route_config(&self, header: &mixdog_store::schema::record::Header) -> mixdog_app_protocol::v2::thread::ThreadRoute;
    /// The saved configuration's change counter (`announceSettingsChange`, providers.mjs): it moves when a settings change is applied, and
    /// a thread then announces `setupChanged`. `None`: no configuration.
    fn settings_changes(&self, thread: &ThreadId) -> Option<SettingsFeed>;
    /// `lastCacheWarmUseAt(sessionId)` (idle-auto-clear-gate.mjs): when a successful cache warm last used the thread's prompt
    /// cache (epoch ms), or 0. Idleness for the idle auto-clear is measured from the last use of the cached prompt, and a warm
    /// that read the cache without writing used it. A host with no warmer has none.
    fn cache_warm_use_at(&self, _thread: &ThreadId) -> f64 {
        0.0
    }
}

/// A thread's feed of the settings change counter, and where it reports the count it has shown (published in its state).
pub struct SettingsFeed {
    pub changes: tokio::sync::watch::Receiver<u64>,
    pub shown: ShownSender,
}

/// Where a thread reports the count it has shown; `release` runs when the feed ends and the sender is dropped.
pub struct ShownSender {
    sender: tokio::sync::watch::Sender<u64>,
    release: Option<Box<dyn FnOnce() + Send + Sync>>,
}

impl ShownSender {
    pub fn new(sender: tokio::sync::watch::Sender<u64>, release: impl FnOnce() + Send + Sync + 'static) -> Self {
        Self { sender, release: Some(Box::new(release)) }
    }
}

impl From<tokio::sync::watch::Sender<u64>> for ShownSender {
    fn from(sender: tokio::sync::watch::Sender<u64>) -> Self {
        Self { sender, release: None }
    }
}

impl std::ops::Deref for ShownSender {
    type Target = tokio::sync::watch::Sender<u64>;
    fn deref(&self) -> &Self::Target {
        &self.sender
    }
}

impl Drop for ShownSender {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            release();
        }
    }
}

impl SettingsFeed {
    /// A feed nobody waits on.
    pub fn unwatched(changes: tokio::sync::watch::Receiver<u64>) -> Self {
        Self { changes, shown: tokio::sync::watch::channel(0).0.into() }
    }
}

/// What a thread's transcript is priced and signed with on its provider (the compaction's own
/// meters), and the request facts the header alone does not hold.
pub struct Books {
    /// The priced media and the image identities of the thread (`MediaLowering`).
    pub media: std::sync::Arc<dyn mixdog_agent::compact::estimate::MediaMeter>,
    pub images: std::sync::Arc<dyn mixdog_agent::compact::pressure::ImageIdentities>,
    /// The provider-native tools its requests carry first (`getNativeTools`).
    pub native: Vec<Value>,
    /// `isAgentModeSession(session)`.
    pub agent_mode: bool,
    /// The whole window of the session's model, whose headroom the trigger keeps free; `None` when unknown.
    pub model_window: Option<u64>,
}

/// `compact(options)` of the session ops: the PreCompact trigger and whether a reduction is required.
pub fn compact_trigger(options: Option<&Value>) -> (&'static str, bool) {
    let require_reduction = options.and_then(|options| options.get("requireReduction")) == Some(&Value::Bool(true));
    (if require_reduction { "auto_clear" } else { "manual" }, require_reduction)
}

/// A user's own `/compact` (`compactCommand`): not a side question's idle-only pass nor an auto-clear, which keep their refusal
/// while a turn runs.
pub fn is_user_compaction(options: Option<&serde_json::Value>) -> bool {
    let set = |key: &str| options.and_then(|options| options.get(key)) == Some(&serde_json::Value::Bool(true));
    !set("idleOnly") && !set("requireReduction")
}

/// The answer of a user's compaction scheduled for the turn's end (`scheduleCompactForTurnEnd`).
pub fn compact_scheduled_for_turn_end() -> serde_json::Value {
    serde_json::json!({ "changed": false, "scheduled": true })
}

/// The answer of a compaction refused because a turn runs.
pub fn compact_in_turn() -> Value {
    serde_json::json!({ "changed": false, "reason": "compact skipped: turn in progress" })
}

/// The header key of a session whose turns an external agent runs (`{ agent, sessionId }`): the conversation's
/// context is the agent's own. A fork, a rewind, a clear and a compaction leave the key behind, so the agent's
/// session, which still holds what they removed, is never continued from them.
pub const AGENT_SESSION: &str = "acpSession";

/// The header key of the context window an external agent reported for its session (its size). While it is there the
/// session's window is the agent's: the catalog's figure for the model no longer derives it anew at a turn's start. A
/// route change derives the window from the catalog again and drops the key.
pub const AGENT_WINDOW: &str = "acpContextWindow";

/// `sideQuestionPrompt`.
fn side_question_prompt(question: &str) -> String {
    [
        "<side-question>",
        "The user is asking you a quick side question. The main agent keeps working on the task on its own;",
        "this exchange does not reach it and does not change that work.",
        "Answer directly, in this one response, from what this conversation already contains.",
        "No tools are available here: do not call any, and do not offer or promise to do anything.",
        "If the conversation does not tell you the answer, say that you do not know.",
        "",
        question,
        "</side-question>",
    ]
    .join("\n")
}

/// `askSideQuestion`: the answer text. Rejects with Node's messages.
pub async fn ask_side_question(side: &dyn SideQuestions, thread: &ThreadId, question: &str, idle: bool) -> Result<String, CoreError> {
    let text = mixdog_js::js_trim(question);
    validate_side_question(side, thread, text).await?;
    let run = side.begin(thread);
    let reply = send_side_question(side, thread, &side_question_prompt(text), idle, false, run).await?;
    if reply.tool_call {
        return Ok(SIDE_QUESTION_TOOL_ATTEMPT.to_owned());
    }
    let answer = mixdog_js::js_trim(&reply.content);
    Ok(if answer.is_empty() { SIDE_QUESTION_EMPTY_ANSWER } else { answer }.to_owned())
}

const BACKGROUND_SIDE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// A question the client asks on its own (`ThreadAskSideParams::background`): `prompt` goes to the fork as written, the
/// session is never compacted to make room for it, it never takes the side run from a question in flight, and a reply
/// that is no answer (a tool call, nothing, no run to ask it on) is the empty text instead of words for the user.
pub async fn ask_in_background(side: &dyn SideQuestions, thread: &ThreadId, prompt: &str) -> Result<String, CoreError> {
    let text = mixdog_js::js_trim(prompt);
    validate_side_prompt(side, thread, text).await?;
    if !side.background_cache_eligible(thread) {
        return Ok(String::new());
    }
    if !side.has_request(thread).await {
        return Err(failure(SIDE_QUESTION_NO_REQUEST));
    }
    let Some(run) = side.begin_free(thread) else { return Ok(String::new()) };
    let cancel = run.cancel.clone();
    let reply = match mixdog_rt::time::timeout(BACKGROUND_SIDE_TIMEOUT, send_side_question(side, thread, text, false, true, run)).await {
        Ok(result) => result?,
        Err(_) => {
            cancel.cancel();
            return Ok(String::new());
        }
    };
    Ok(if reply.tool_call { String::new() } else { mixdog_js::js_trim(&reply.content).to_owned() })
}

async fn validate_side_prompt(side: &dyn SideQuestions, thread: &ThreadId, question: &str) -> Result<(), CoreError> {
    if question.is_empty() {
        return Err(failure("Side question is empty."));
    }
    if let Some(refusal) = side.refusal(thread).await {
        return Err(failure(&refusal));
    }
    Ok(())
}

async fn validate_side_question(side: &dyn SideQuestions, thread: &ThreadId, question: &str) -> Result<(), CoreError> {
    validate_side_prompt(side, thread, question).await?;
    if !side.has_request(thread).await {
        return Err(failure(SIDE_QUESTION_NO_REQUEST));
    }
    Ok(())
}

async fn send_side_question(
    side: &dyn SideQuestions,
    thread: &ThreadId,
    prompt: &str,
    idle: bool,
    background: bool,
    run: SideRun,
) -> Result<SideReply, CoreError> {
    let sent = if background {
        side.send_background(thread, prompt, SIDE_QUESTION_TOOL_STUB, &run.cancel).await
    } else {
        side.send(thread, prompt, SIDE_QUESTION_TOOL_STUB, idle, &run.cancel).await
    };
    // A cancel that raced the reply wins over it (`if (run.signal.aborted) throw ...`).
    if run.cancel.is_cancelled() || matches!(sent, Err(SideFailure::Aborted)) {
        return Err(failure(SIDE_QUESTION_CANCELED));
    }
    match sent {
        Ok(reply) => Ok(reply),
        Err(SideFailure::Failed(message)) => Err(failure(&message)),
        Err(SideFailure::Aborted) => unreachable!("handled above"),
    }
}

/// A refusal as the wire carries it: Node's plain `Error`, its message the whole answer.
pub fn failure(message: &str) -> CoreError {
    mixdog_core_base::support::failed("session", message)
}
