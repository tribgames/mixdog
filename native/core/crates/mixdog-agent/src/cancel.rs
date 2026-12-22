//! An abort signal that remembers who aborted it and why. The text of a cancelled wait depends
//! on the source: the agent job says [`JOB_CANCELLED`], a parent session's signal brings its own
//! reason, and a bare `abort()` reads [`ABORTED`].

use std::sync::{Arc, Mutex, PoisonError};

use tokio_util::sync::CancellationToken;
use tokio_util::sync::DropGuard;

use crate::interrupt::AbortReason;

/// What `signal.abort()` with no reason reads in Node (the `AbortError` DOMException's message).
pub const ABORTED: &str = "This operation was aborted";

/// The reason the agent job's own controller aborts with before it is admitted (`job-start.mjs`).
pub const JOB_CANCELLED: &str = "agent task cancelled before resource admission";

/// The reason a session's controller aborts with when the session closes. The provider request's
/// signal is that controller's, so a wait ended by it reads this text. A job's cancel closes its
/// worker session with [`AGENT_TASK_CANCEL`]; `agent close`, session delete and teardown close with
/// their own reasons; a user stop is [`USER_CANCEL`]. A steer aborts nothing: it queues behind the
/// running turn.
pub fn session_closed(session_id: &str, detail: &str) -> String {
    format!("Session \"{session_id}\" closed: {detail}")
}

/// `closeSession(id, reason)`.
pub fn close_session_reason(session_id: &str, reason: &str) -> String {
    session_closed(session_id, &format!("closeSession (reason={reason})"))
}

/// `abortSessionTurn(id, reason)`.
pub fn abort_session_turn_reason(session_id: &str, reason: &str) -> String {
    session_closed(session_id, &format!("abortSessionTurn (reason={reason})"))
}

/// `abortRuntime`'s outer abort, which reaches the session's controller first when a turn is
/// active (`runtime abort (reason=…)`).
pub fn runtime_abort_reason(session_id: &str, reason: &str) -> String {
    session_closed(session_id, &format!("runtime abort (reason={reason})"))
}

/// The close reason of a cancelled agent job (`job-start.mjs`).
pub const AGENT_TASK_CANCEL: &str = "agent-task-cancel";

/// `abortRuntime`'s default reason, for a caller that names none.
pub const CLI_ABORT: &str = "cli-abort";

/// The reason of a user's Stop (`abort.mjs:118`, passed on by `abortGoalTurn` to `abortRuntime`).
pub const USER_CANCEL: &str = "user-cancel";

/// A signal's reason when a parent signal aborted with none (`linkParentSignalToSession`).
pub const PARENT_ABORTED: &str = "parent signal aborted";

/// What a session's turn is stopped with: the text Node's `SessionClosedError` carries, and the close reason it
/// names (`closeReason`, which `finalizeInterruptedTurn` reads). A path that names none in Node uses
/// [`AbortReason::Unnamed`].
#[derive(Clone, Debug, PartialEq)]
pub struct Abort {
    pub message: String,
    pub reason: AbortReason,
}

impl Abort {
    /// `closeSession(id, reason)`.
    pub fn close_session(session_id: &str, reason: &str) -> Self {
        Self { message: close_session_reason(session_id, reason), reason: AbortReason::from_name(reason) }
    }

    /// `abortSessionTurn(id, reason)`.
    pub fn abort_session_turn(session_id: &str, reason: &str) -> Self {
        Self { message: abort_session_turn_reason(session_id, reason), reason: AbortReason::from_name(reason) }
    }

    /// `abortRuntime(reason)`.
    pub fn runtime_abort(session_id: &str, reason: &str) -> Self {
        Self { message: runtime_abort_reason(session_id, reason), reason: AbortReason::from_name(reason) }
    }

    /// Teardown's `quiesce(reason)`: the runtime closes with `reason`.
    pub fn runtime_close(session_id: &str, reason: &str) -> Self {
        Self { message: session_closed(session_id, &format!("runtime close (reason={reason})")), reason: AbortReason::from_name(reason) }
    }

    /// A signal's own abort, text and close reason as it carries them.
    pub fn of_signal(signal: &Cancel) -> Self {
        Self { message: signal.reason(), reason: signal.close_reason() }
    }
}

/// One tool call spawned by a turn that has not yet returned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InFlightTool {
    pub call_id: String,
    pub tool_name: String,
}

/// Tracks every spawned tool call of one turn until its task actually ends (even after the batch
/// detaches cancelled calls so an ordinary Stop returns immediately).
#[derive(Clone, Default)]
pub struct InFlightTools {
    inner: Arc<InFlightToolsInner>,
}

#[derive(Default)]
struct InFlightToolsInner {
    state: Mutex<InFlightToolsState>,
    notify: tokio::sync::Notify,
    parents: Vec<InFlightTools>,
}

#[derive(Default)]
struct InFlightToolsState {
    next_id: u64,
    active: Vec<(u64, InFlightTool)>,
}

/// Guard held by a spawned tool call task; drops when the call ends and wakes [`InFlightTools::settled`].
pub struct InFlightToolGuard {
    inner: Arc<InFlightToolsInner>,
    token: u64,
    _parents: Vec<InFlightToolGuard>,
}

impl Drop for InFlightToolGuard {
    fn drop(&mut self) {
        let empty = {
            let mut state = self.inner.state.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(pos) = state.active.iter().position(|(id, _)| *id == self.token) {
                state.active.swap_remove(pos);
            }
            state.active.is_empty()
        };
        if empty {
            self.inner.notify.notify_waiters();
        }
    }
}

impl InFlightTools {
    /// Creates a tracker whose active tool calls also mirror into `parents`.
    pub fn with_parents(parents: impl IntoIterator<Item = InFlightTools>) -> Self {
        let parents: Vec<InFlightTools> = parents.into_iter().collect();
        if parents.is_empty() {
            return Self::default();
        }
        Self { inner: Arc::new(InFlightToolsInner { state: Mutex::default(), notify: tokio::sync::Notify::new(), parents }) }
    }

    /// Registers one in-flight tool call until the returned guard is dropped.
    pub fn track(&self, call_id: impl Into<String>, tool_name: impl Into<String>) -> InFlightToolGuard {
        let call_id = call_id.into();
        let tool_name = tool_name.into();
        let parents: Vec<InFlightToolGuard> = self.inner.parents.iter().map(|parent| parent.track(call_id.clone(), tool_name.clone())).collect();
        let mut state = self.inner.state.lock().unwrap_or_else(PoisonError::into_inner);
        let token = state.next_id;
        state.next_id = state.next_id.wrapping_add(1);
        state.active.push((token, InFlightTool { call_id, tool_name }));
        InFlightToolGuard { inner: Arc::clone(&self.inner), token, _parents: parents }
    }

    pub fn is_empty(&self) -> bool {
        self.inner.state.lock().unwrap_or_else(PoisonError::into_inner).active.is_empty()
    }

    /// Snapshot of currently in-flight tool calls, deduplicated by `call_id`.
    pub fn active(&self) -> Vec<InFlightTool> {
        let state = self.inner.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for (_, tool) in &state.active {
            if seen.insert(tool.call_id.as_str()) {
                out.push(tool.clone());
            }
        }
        out
    }

    /// Resolves once every tracked tool call has ended. Cancel-safe.
    pub async fn settled(&self) {
        loop {
            let notified = self.inner.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_empty() {
                return;
            }
            notified.await;
        }
    }
}

#[derive(Clone, Default)]
pub struct Cancel {
    token: CancellationToken,
    reason: Arc<Mutex<Option<String>>>,
    /// The close reason of the first abort.
    close: Arc<Mutex<Option<AbortReason>>>,
    /// Spawned tool calls of the turn sharing this signal that have not yet finished.
    tools: InFlightTools,
    /// A linked signal's hold on the relay from its sources ([`Cancel::linked`]): the relay ends once every handle of the
    /// signal is gone, so a token taken from it ([`Cancel::token`]) hears its sources only while one is held.
    _relay: Option<Arc<DropGuard>>,
}

impl Cancel {
    pub fn new() -> Self {
        Self::default()
    }

    /// A run's own token as a signal. It carries no reason of its own, so a wait it ends reads
    /// as a bare `abort()` ([`ABORTED`]).
    pub fn from_token(token: &CancellationToken) -> Self {
        Self::from_token_with_parent_tools(token, std::iter::empty())
    }

    /// Like [`Self::from_token`], mirroring every tool call tracked on this signal into `parents`.
    pub fn from_token_with_parent_tools(token: &CancellationToken, parents: impl IntoIterator<Item = InFlightTools>) -> Self {
        Self { token: token.clone(), reason: Arc::default(), close: Arc::default(), tools: InFlightTools::with_parents(parents), _relay: None }
    }

    /// This signal and its reasons, for tool calls that the turn's end does not wait for.
    pub fn untracked(&self) -> Self {
        Self { tools: InFlightTools::default(), ..self.clone() }
    }

    /// Tracker of spawned tool calls belonging to the turn that owns this signal.
    pub fn in_flight_tools(&self) -> &InFlightTools {
        &self.tools
    }

    /// Registers one spawned tool call on this turn's tracker until the guard drops.
    pub fn track_tool_call(&self, call_id: impl Into<String>, tool_name: impl Into<String>) -> InFlightToolGuard {
        self.tools.track(call_id, tool_name)
    }

    /// `controller.abort(reason)` of a source that is not a session close (an agent job's cancel, the watchdog,
    /// a parent signal): Node gives it no `closeReason`, so it reads [`AbortReason::Unnamed`]. The first abort
    /// keeps its reason.
    pub fn abort(&self, reason: &str) {
        self.abort_with(&Abort { message: reason.to_owned(), reason: AbortReason::Unnamed });
    }

    /// A session's turn stopped by `abort`; the first abort keeps its text and its close reason.
    pub fn abort_with(&self, abort: &Abort) {
        let mut slot = self.reason.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_none() {
            *slot = Some(abort.message.clone());
            *self.close.lock().unwrap_or_else(PoisonError::into_inner) = Some(abort.reason);
        }
        drop(slot);
        self.token.cancel();
    }

    /// The close reason of the first abort ([`AbortReason::Unnamed`] when it names none).
    pub fn close_reason(&self) -> AbortReason {
        (*self.close.lock().unwrap_or_else(PoisonError::into_inner)).unwrap_or(AbortReason::Unnamed)
    }

    /// `abort()` with no reason.
    pub fn abort_default(&self) {
        self.abort(ABORTED);
    }

    pub fn is_aborted(&self) -> bool {
        self.token.is_cancelled()
    }

    /// The signal as a token, for a wait that takes one: cancelled when this aborts.
    pub fn token(&self) -> CancellationToken {
        self.token.clone()
    }

    /// Resolves when aborted.
    pub async fn cancelled(&self) {
        self.token.cancelled().await;
    }

    /// `abortError(signal).message`.
    pub fn reason(&self) -> String {
        self.reason.lock().unwrap_or_else(PoisonError::into_inner).clone().unwrap_or_else(|| ABORTED.to_owned())
    }

    /// `composeAgentDispatchAbortSignal`: aborts with the reason of the first source to abort
    /// (the first already-aborted one in declaration order). Needs a running runtime.
    pub fn linked(sources: &[Cancel]) -> Self {
        let linked = Self {
            token: CancellationToken::new(),
            reason: Arc::default(),
            close: Arc::default(),
            tools: InFlightTools::with_parents(sources.iter().map(|s| s.in_flight_tools().clone())),
            _relay: None,
        };
        if let Some(done) = sources.iter().find(|s| s.is_aborted()) {
            linked.abort_with(&Abort::of_signal(done));
            return linked;
        }
        if sources.is_empty() {
            return linked;
        }
        let (out, sources, released) = (linked.clone(), sources.to_vec(), CancellationToken::new());
        let relay = released.clone().drop_guard();
        tokio::spawn(async move {
            let waits = sources.iter().map(|s| Box::pin(s.token.cancelled()));
            tokio::select! {
                biased;
                (_, index, _) = futures::future::select_all(waits) => out.abort_with(&Abort::of_signal(&sources[index])),
                () = released.cancelled() => {}
                () = out.token.cancelled() => {}
            }
        });
        Self { _relay: Some(Arc::new(relay)), ..linked }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A linked signal let go before any source fired leaves nothing waiting on its sources: a sub-agent that ended
    /// normally does not keep a relay parked on its parent's signal.
    #[tokio::test]
    async fn a_linked_signal_let_go_unfired_lets_go_of_its_sources() {
        let parent = Cancel::new();
        let linked = Cancel::linked(std::slice::from_ref(&parent));
        assert_eq!(Arc::strong_count(&parent.reason), 2, "the relay holds the source while the signal is held");
        drop(linked);
        // The current-thread scheduler runs the woken relay before this test resumes.
        tokio::task::yield_now().await;
        assert_eq!(Arc::strong_count(&parent.reason), 1, "the relay ended with the signal");
    }
}
