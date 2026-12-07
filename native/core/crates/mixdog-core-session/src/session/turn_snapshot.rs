//! The turn's review boundary (`turn-run/snapshot-tracker.mjs`): the worktree baseline is taken
//! once the turn's workspace is final, never on the first-token path, and every tool execution
//! of the turn waits for it, so no tool changes the worktree before the baseline exists.

use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::AtomicU8;
use std::sync::atomic::Ordering;

use std::time::Duration;

use async_trait::async_trait;
use mixdog_agent::cancel::Cancel;
use mixdog_agent::env::GateCall;
use mixdog_agent::env::GateDecision;
use mixdog_agent::env::ToolGate;
use mixdog_core_api::turn_review::TurnOpen;
use mixdog_core_api::turn_review::TurnReviewApi;
use mixdog_core_api::turn_review::TurnToken;
use mixdog_rt::TaskClass;
use tokio::sync::watch;

/// `turnCleanupSettleMs` (`turn-run.mjs`): how long a finishing turn waits for its review to seal.
pub const TURN_CLEANUP_SETTLE: Duration = Duration::from_millis(2_000);

/// One turn's review: begun with [`start`](Self::start), sealed by the actor at settle.
#[derive(Clone)]
pub struct TurnSnapshot {
    inner: Arc<Inner>,
}

const BEGIN_PENDING: u8 = 0;
const BEGIN_STARTED: u8 = 1;
const BEGIN_SKIPPED: u8 = 2;

struct Inner {
    review: Arc<dyn TurnReviewApi>,
    session: String,
    open: TurnOpen,
    begin_state: AtomicU8,
    /// Set by the first `start`: resolves to `begin_turn`'s token (`None` when nothing began).
    started: OnceLock<watch::Receiver<Option<Option<TurnToken>>>>,
}

impl TurnSnapshot {
    /// The review the turn's tools record their changes to.
    pub fn api(&self) -> Arc<dyn TurnReviewApi> {
        self.inner.review.clone()
    }

    /// `checkpoint_id` is the turn's own checkpoint (submission id, or input item id for a wake
    /// or other turn without one).
    pub fn new(review: Arc<dyn TurnReviewApi>, session: &str, checkpoint_id: &str) -> Self {
        let open = TurnOpen { checkpoint_id: mixdog_js::js_trim(checkpoint_id).to_owned() };
        Self { inner: Arc::new(Inner { review, session: session.to_owned(), open, begin_state: AtomicU8::new(BEGIN_PENDING), started: OnceLock::new() }) }
    }

    /// `tracker.start`: the turn's workspace is final at `worktree`; the baseline is taken in the
    /// background. Only the first call begins.
    pub fn start(&self, worktree: &str) {
        let (tx, rx) = watch::channel(None);
        if self.inner.started.set(rx).is_err() {
            return;
        }
        let (inner, worktree) = (self.inner.clone(), worktree.to_owned());
        drop(mixdog_rt::spawn("turn-review-begin", TaskClass::Work, async move {
            if inner.begin_state.compare_exchange(BEGIN_PENDING, BEGIN_STARTED, Ordering::SeqCst, Ordering::SeqCst).is_err() {
                let _ = tx.send(Some(None));
                return;
            }
            let token = inner.review.begin_turn(&worktree, &inner.session, inner.open.clone()).await;
            let _ = tx.send(Some(token));
        }));
    }

    /// `beforeToolExecution`: resolves once the baseline exists (at once when the turn never
    /// began a review).
    pub async fn ready(&self) -> Option<TurnToken> {
        let mut rx = self.inner.started.get()?.clone();
        rx.wait_for(Option::is_some).await.ok().and_then(|token| token.clone()).flatten()
    }

    /// Marks the first tool dispatch of this turn so background turn-start raw-byte recovery
    /// copies that finish afterward are not admitted as pre-turn exact bytes. Non-blocking.
    pub fn note_tool_dispatch(&self) {
        let cp = self.checkpoint().unwrap_or_else(|| self.inner.open.checkpoint_id.clone());
        self.inner.review.note_turn_tool_dispatch(&self.inner.session, &cp);
    }

    /// The checkpoint the turn's changes are recorded under, once its review began.
    pub fn checkpoint(&self) -> Option<String> {
        let rx = self.inner.started.get()?;
        match &*rx.borrow() {
            Some(Some(token)) => Some(token.checkpoint_id.clone()).filter(|id| !id.is_empty()),
            Some(None) => None,
            None => (self.inner.begin_state.load(Ordering::SeqCst) == BEGIN_STARTED).then(|| self.inner.open.checkpoint_id.clone()).filter(|id| !id.is_empty()),
        }
    }

    /// `tracker.finish(signal)`: a cancelled turn keeps its edits as a change record, sealed in
    /// the background once its baseline exists, and only the generation it began; any other turn
    /// is sealed and its summary read before it reports settled, bounded together by
    /// [`TURN_CLEANUP_SETTLE`]: a slow seal goes on detached, and the run's cancel ends the wait
    /// at once. A turn that never began a review seals nothing. Returns the sealed changed-file
    /// summary when both the seal and summary read completed within the settle budget.
    pub async fn finish(&self, cancel: &Cancel) -> Option<mixdog_protocol::TurnEndChanges> {
        self.finish_with_late(cancel, None).await
    }

    /// Like [`Self::finish`], invoking `on_late` with `(checkpoint_id, changes)` if the detached
    /// seal and summary read finish after `finish` already returned `None` (deadline, cancel, or
    /// background cancel), so the turn's stored `TurnEnd` gains `changes` once the record exists.
    pub async fn finish_with_late(
        &self,
        cancel: &Cancel,
        on_late: Option<Box<dyn FnOnce(String, mixdog_protocol::TurnEndChanges) + Send + 'static>>,
    ) -> Option<mixdog_protocol::TurnEndChanges> {
        if self.inner.started.get().is_none() {
            return None;
        }
        let background = cancel.is_aborted();
        if background && self.inner.begin_state.compare_exchange(BEGIN_PENDING, BEGIN_SKIPPED, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            return None;
        }
        self.inner.review.close_turn(&self.inner.session, &self.inner.open.checkpoint_id);
        // When undo stopped this turn, undo's stopping phase awaits in-flight tools and seals the
        // review afterward (or seals on abandon); sealing here would drop late tool writes before
        // undo prepare. Ordinary Stops seal immediately without waiting on tools.
        if background && cancel.reason() == mixdog_agent::cancel::runtime_abort_reason(&self.inner.session, super::undo_work::UNDO_CANCEL_REASON) {
            return None;
        }
        let (done_tx, mut done_rx) = tokio::sync::oneshot::channel::<Option<mixdog_protocol::TurnEndChanges>>();
        let this = self.clone();
        drop(mixdog_rt::spawn("turn-review-seal", TaskClass::Work, async move {
            let token = this.ready().await;
            let sealed = if token.is_some() || !background { this.inner.review.complete_turn(&this.inner.session, token.as_ref()).await } else { false };
            let changes = if sealed { this.sealed_changes().await } else { None };
            if let Err(Some(late)) = done_tx.send(changes)
                && let Some(notify) = on_late
                && let Some(cp) = this.checkpoint()
            {
                notify(cp, late);
            }
        }));
        if background {
            done_rx.close();
            return None;
        }
        let deadline = mixdog_rt::time::sleep(TURN_CLEANUP_SETTLE);
        tokio::pin!(deadline);
        tokio::select! {
            done = &mut done_rx => done.ok().flatten(),
            _ = &mut deadline => {
                done_rx.close();
                done_rx.try_recv().ok().flatten()
            }
            _ = cancel.cancelled() => {
                done_rx.close();
                done_rx.try_recv().ok().flatten()
            }
        }
    }

    /// Reads the sealed changed-file summary for this turn's checkpoint after sealing completed,
    /// matching `getTurnChanges` ordering (inside files, then outside) and flags.
    pub async fn sealed_changes(&self) -> Option<mixdog_protocol::TurnEndChanges> {
        let checkpoint_id = self.checkpoint()?;
        let reply = self
            .inner
            .review
            .turn_changes(&self.inner.session, mixdog_core_api::turn_review::ChangesRead { checkpoint_id, patch: false, file: None })
            .await
            .ok()?;
        turn_end_changes_from_reply(&reply)
    }
}

/// Authoritative outcome of a mutation-time `turn_changes` read.
/// Errors and non-terminal statuses (`pending`, unknown) yield `Unchanged` so cached `changes`
/// is never stripped on transient failure.
pub(crate) enum TurnChangesOutcome {
    Ready(Option<mixdog_protocol::TurnEndChanges>),
    Missing,
    Unchanged,
}

pub(crate) fn turn_changes_outcome_from_reply(reply: &mixdog_core_api::turn_review::Reply) -> TurnChangesOutcome {
    match reply.get("status").and_then(serde_json::Value::as_str) {
        Some("ready") => TurnChangesOutcome::Ready(turn_end_changes_from_reply(reply)),
        Some("missing") => TurnChangesOutcome::Missing,
        _ => TurnChangesOutcome::Unchanged,
    }
}

pub(crate) async fn read_turn_changes_outcome(review: &Arc<dyn TurnReviewApi>, session_id: &str, checkpoint_id: &str) -> TurnChangesOutcome {
    let Ok(reply) =
        review.turn_changes(session_id, mixdog_core_api::turn_review::ChangesRead { checkpoint_id: checkpoint_id.to_owned(), patch: false, file: None }).await
    else {
        return TurnChangesOutcome::Unchanged;
    };
    turn_changes_outcome_from_reply(&reply)
}

pub(crate) fn turn_end_changes_from_reply(reply: &mixdog_core_api::turn_review::Reply) -> Option<mixdog_protocol::TurnEndChanges> {
    use mixdog_protocol::TurnEndChangeFile;
    use mixdog_protocol::TurnEndChangeState;
    use mixdog_protocol::TurnEndChangeStatus;
    use mixdog_protocol::TurnEndChanges;
    use serde_json::Value;

    if reply.get("status").and_then(Value::as_str) != Some("ready") {
        return None;
    }
    let raw_files = reply.get("files").and_then(Value::as_array)?;
    let count = |obj: &serde_json::Map<String, Value>, key: &str| -> u64 {
        obj.get(key).and_then(|v| v.as_u64().or_else(|| v.as_f64().filter(|n| n.is_finite() && *n > 0.0).map(|n| n as u64))).unwrap_or(0)
    };
    let mut files = Vec::with_capacity(raw_files.len());
    for entry in raw_files {
        let Some(obj) = entry.as_object() else { continue };
        let Some(path) = obj.get("path").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()) else {
            continue;
        };
        let old_path = obj.get("oldPath").and_then(Value::as_str).map(str::trim).filter(|p| !p.is_empty()).map(str::to_owned);
        let status = match obj.get("status").and_then(Value::as_str) {
            Some("A") => TurnEndChangeStatus::A,
            Some("D") => TurnEndChangeStatus::D,
            Some("R") => TurnEndChangeStatus::R,
            _ => TurnEndChangeStatus::M,
        };
        let state = match obj.get("state").and_then(Value::as_str) {
            Some("reverted") => Some(TurnEndChangeState::Reverted),
            Some("applied") => Some(TurnEndChangeState::Applied),
            _ => None,
        };
        let reason = obj.get("reason").and_then(Value::as_str).map(str::trim).filter(|r| !r.is_empty()).map(str::to_owned);
        files.push(TurnEndChangeFile {
            path: path.to_owned(),
            old_path,
            status,
            additions: count(obj, "additions"),
            deletions: count(obj, "deletions"),
            binary: (obj.get("binary") == Some(&Value::Bool(true))).then_some(true),
            ignored: (obj.get("ignored") == Some(&Value::Bool(true))).then_some(true),
            outside: (obj.get("outside") == Some(&Value::Bool(true))).then_some(true),
            outside_tools: (obj.get("outsideTools") == Some(&Value::Bool(true))).then_some(true),
            unmeasured: (obj.get("unmeasured") == Some(&Value::Bool(true))).then_some(true),
            state,
            reason,
        });
    }
    if files.is_empty() {
        return None;
    }
    let root = reply.get("root").and_then(Value::as_str).map(str::trim).filter(|r| !r.is_empty()).map(str::to_owned);
    Some(TurnEndChanges { root, files })
}

/// The run's tool gate with the turn's review in front: no call is judged (and so none
/// executes) before the baseline exists.
pub struct ReviewGate {
    snapshot: TurnSnapshot,
    inner: Arc<dyn ToolGate>,
}

impl ReviewGate {
    pub fn new(snapshot: TurnSnapshot, inner: Arc<dyn ToolGate>) -> Self {
        Self { snapshot, inner }
    }
}

#[async_trait]
impl ToolGate for ReviewGate {
    async fn check_call(&self, call_id: &str, call: &GateCall) -> GateDecision {
        self.snapshot.ready().await;
        self.snapshot.note_tool_dispatch();
        self.inner.check_call(call_id, call).await
    }

    async fn refresh_policy(&self, call: &GateCall) {
        self.inner.refresh_policy(call).await
    }

    fn pre_dispatch_deny(&self, call: &GateCall) -> Option<String> {
        self.inner.pre_dispatch_deny(call)
    }

    fn deferred_call_denial(&self, call: &GateCall) -> Option<String> {
        self.inner.deferred_call_denial(call)
    }

    fn apply_approval(&self, call: &GateCall, decision: &mixdog_protocol::ToolApprovalDecision) -> GateCall {
        self.inner.apply_approval(call, decision)
    }

    async fn check_outside_call(&self, call_id: &str, call: &GateCall) -> Option<GateDecision> {
        self.snapshot.ready().await;
        self.snapshot.note_tool_dispatch();
        self.inner.check_outside_call(call_id, call).await
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::time::Duration;

    use async_trait::async_trait;
    use mixdog_agent::cancel::Cancel;
    use mixdog_core_api::turn_review as tr;
    use tokio::sync::Notify;

    use super::TURN_CLEANUP_SETTLE;
    use super::TurnSnapshot;

    /// A review whose baseline answers a token and whose seal or summary read can be wedged.
    #[derive(Default)]
    struct Wedged {
        sealing: Notify,
        release_seal: Notify,
        sealed: Mutex<Vec<Option<u64>>>,
        closed: Mutex<Vec<(String, String)>>,
        begin_entered: Notify,
        changes_entered: Notify,
        block_begin: bool,
        seal_immediate: bool,
        release_on_notify: bool,
        block_changes: bool,
        changes_reply: Mutex<Option<Result<tr::Reply, tr::ReviewError>>>,
    }

    #[async_trait]
    impl tr::TurnReviewApi for Wedged {
        async fn record_call(&self, _: &str, _: &str, _: &str, _: Vec<tr::CallChange>) {}
        async fn record_tool_changes(&self, _: &str, _: &str, _: Vec<tr::CallChange>) {}
        fn take_call_diff(&self, _: &str) -> Option<String> {
            None
        }
        fn note_change(&self, _: Option<&[String]>) {}
        async fn begin_turn(&self, _: &str, _: &str, open: tr::TurnOpen) -> Option<tr::TurnToken> {
            self.begin_entered.notify_one();
            if self.block_begin {
                std::future::pending::<()>().await;
            }
            Some(tr::TurnToken { generation: 1, checkpoint_id: open.checkpoint_id })
        }
        fn close_turn(&self, session_id: &str, checkpoint_id: &str) {
            self.closed.lock().unwrap().push((session_id.to_owned(), checkpoint_id.to_owned()));
        }
        async fn complete_turn(&self, _: &str, expected: Option<&tr::TurnToken>) -> bool {
            self.sealed.lock().unwrap().push(expected.map(|t| t.generation));
            self.sealing.notify_one();
            if self.seal_immediate {
                return true;
            }
            if self.release_on_notify {
                self.release_seal.notified().await;
                return true;
            }
            std::future::pending().await
        }
        fn begin_agent_review(&self, _: &str, _: &str, _: &str, _: &str) -> Option<Box<dyn tr::AgentReview>> {
            None
        }
        fn forget_session(&self, _: &str) {}
        async fn turn_review_diff(&self, _: &str, _: &str, _: tr::ReviewRead) -> tr::Reply {
            unimplemented!()
        }
        async fn turn_review_file_patch(&self, _: &str, _: &str, _: &str) -> tr::Reply {
            unimplemented!()
        }
        async fn session_review_diff(&self, _: &str, _: &str) -> tr::Reply {
            unimplemented!()
        }
        async fn session_review_file_patch(&self, _: &str, _: &str, _: &str, _: &str) -> tr::Reply {
            unimplemented!()
        }
        async fn revert_turn_review(&self, _: &str, _: &str, _: &str) -> Result<tr::Reply, tr::ReviewError> {
            unimplemented!()
        }
        async fn revert_turn_review_file(&self, _: &str, _: &str, _: &str, _: &str) -> Result<tr::Reply, tr::ReviewError> {
            unimplemented!()
        }
        async fn turn_changes(&self, _: &str, _: tr::ChangesRead) -> Result<tr::Reply, tr::ReviewError> {
            self.changes_entered.notify_one();
            if self.block_changes {
                std::future::pending::<()>().await;
            }
            if let Some(reply) = self.changes_reply.lock().unwrap().clone() {
                return reply;
            }
            Ok(tr::Reply::new())
        }
        async fn revert_turn_changes(&self, _: &str, _: &str, _: Option<&str>, _: f64) -> Result<tr::Reply, tr::ReviewError> {
            unimplemented!()
        }
        async fn reapply_turn_changes(&self, _: &str, _: &str, _: Option<&str>, _: f64) -> Result<tr::Reply, tr::ReviewError> {
            unimplemented!()
        }
        async fn clear_change_history(&self, _: &str) -> Result<tr::Reply, tr::ReviewError> {
            unimplemented!()
        }
    }

    fn started() -> (Arc<Wedged>, TurnSnapshot) {
        mixdog_rt::testing::tokens();
        let review = Arc::new(Wedged::default());
        let snapshot = TurnSnapshot::new(review.clone(), "s1", "cp-1");
        snapshot.start("/work");
        (review, snapshot)
    }

    /// A seal that never returns does not hold the turn's end past `turnCleanupSettleMs`; it goes on detached
    /// and omits `changes`.
    #[tokio::test(start_paused = true)]
    async fn a_seal_that_never_returns_ends_at_the_settle_limit() {
        let (review, snapshot) = started();
        let cancel = Cancel::new();
        let ended = mixdog_rt::time::timeout(TURN_CLEANUP_SETTLE + Duration::from_millis(1), snapshot.finish(&cancel)).await;
        assert_eq!(ended.expect("finish waited past the settle limit"), None);
        assert_eq!(*review.sealed.lock().unwrap(), vec![Some(1)]);
    }

    /// Regression (Item 4): a summary read (`turn_changes`) that stalls after sealing is bounded by
    /// the same `TURN_CLEANUP_SETTLE` deadline and omits `changes` instead of hanging turn end.
    #[tokio::test(start_paused = true)]
    async fn a_stalled_changes_read_is_bounded_by_the_same_settle_limit() {
        mixdog_rt::testing::tokens();
        let review = Arc::new(Wedged { seal_immediate: true, block_changes: true, ..Wedged::default() });
        let snapshot = TurnSnapshot::new(review.clone(), "s1", "cp-slow-read");
        snapshot.start("/work");
        let cancel = Cancel::new();
        let ended = mixdog_rt::time::timeout(TURN_CLEANUP_SETTLE + Duration::from_millis(1), snapshot.finish(&cancel)).await;
        assert_eq!(ended.expect("finish waited past the settle limit on stalled changes read"), None);
        assert_eq!(*review.sealed.lock().unwrap(), vec![Some(1)]);
    }

    /// Regression (Item 4): cancelling during the post-seal summary read ends `finish` immediately
    /// and omits `changes`.
    #[tokio::test(start_paused = true)]
    async fn a_cancel_during_changes_read_ends_finish_at_once() {
        mixdog_rt::testing::tokens();
        let review = Arc::new(Wedged { seal_immediate: true, block_changes: true, ..Wedged::default() });
        let snapshot = TurnSnapshot::new(review.clone(), "s1", "cp-cancel-read");
        snapshot.start("/work");
        let cancel = Cancel::new();
        let waiting = {
            let (snapshot, cancel) = (snapshot.clone(), cancel.clone());
            tokio::spawn(async move { snapshot.finish(&cancel).await })
        };
        review.changes_entered.notified().await;
        cancel.abort_default();
        let ended = mixdog_rt::time::timeout(Duration::from_millis(1), waiting).await;
        assert_eq!(ended.expect("finish outlived cancel during changes read").unwrap(), None);
    }

    /// The run's cancel ends the wait for the seal at once.
    #[tokio::test(start_paused = true)]
    async fn a_cancel_ends_the_wait_for_the_seal() {
        let (review, snapshot) = started();
        let cancel = Cancel::new();
        let waiting = {
            let (snapshot, cancel) = (snapshot.clone(), cancel.clone());
            tokio::spawn(async move { snapshot.finish(&cancel).await })
        };
        review.sealing.notified().await;
        cancel.abort_default();
        let ended = mixdog_rt::time::timeout(Duration::from_millis(1), waiting).await;
        assert!(ended.is_ok(), "finish outlived the cancel");
    }

    /// On cancel while `begin_turn`'s baseline is still pending, `finish` synchronously calls
    /// `close_turn` before returning so workers completing after turn end park for the next turn.
    #[tokio::test(start_paused = true)]
    async fn a_cancelled_finish_synchronously_closes_the_turn_before_returning() {
        mixdog_rt::testing::tokens();
        let review = Arc::new(Wedged { block_begin: true, ..Wedged::default() });
        let snapshot = TurnSnapshot::new(review.clone(), "s1", "cp-2");
        snapshot.start("/work");
        review.begin_entered.notified().await;

        let cancel = Cancel::new();
        cancel.abort_default();
        let ended = mixdog_rt::time::timeout(Duration::from_millis(1), snapshot.finish(&cancel)).await;
        assert!(ended.is_ok(), "cancelled finish must return immediately");
        assert_eq!(*review.closed.lock().unwrap(), vec![("s1".to_owned(), "cp-2".to_owned())]);
        assert_eq!(snapshot.checkpoint().as_deref(), Some("cp-2"));
    }

    /// Regression (Round 4c): when a seal misses `TURN_CLEANUP_SETTLE`, `finish_with_late` returns
    /// `None` at the settle limit and delivers the late `TurnEndChanges` via `on_late` once the
    /// detached seal finishes and `turn_changes` is ready.
    #[tokio::test(start_paused = true)]
    async fn a_late_seal_delivers_changes_after_settle_limit() {
        mixdog_rt::testing::tokens();
        let ready: tr::Reply = serde_json::from_value(serde_json::json!({
            "status": "ready",
            "checkpointId": "cp-late",
            "root": "/work",
            "files": [{ "path": "a.txt", "status": "M", "additions": 1, "deletions": 0, "state": "applied" }]
        }))
        .unwrap();
        let review = Arc::new(Wedged { release_on_notify: true, changes_reply: Mutex::new(Some(Ok(ready))), ..Wedged::default() });
        let snapshot = TurnSnapshot::new(review.clone(), "s1", "cp-late");
        snapshot.start("/work");

        let (late_tx, late_rx) = tokio::sync::oneshot::channel();
        let cancel = Cancel::new();
        let ended = mixdog_rt::time::timeout(
            TURN_CLEANUP_SETTLE + Duration::from_millis(1),
            snapshot.finish_with_late(
                &cancel,
                Some(Box::new(move |cp, changes| {
                    let _ = late_tx.send((cp, changes));
                })),
            ),
        )
        .await;
        assert_eq!(ended.expect("finish waited past settle limit"), None);

        review.release_seal.notify_one();
        let (cp, late) = mixdog_rt::time::timeout(Duration::from_secs(1), late_rx).await.expect("late delivery").expect("late payload");
        assert_eq!(cp, "cp-late");
        assert_eq!(late.root.as_deref(), Some("/work"));
        assert_eq!(late.files.len(), 1);
        assert_eq!(late.files[0].path, "a.txt");
    }

    /// Regression (Round 4b): a failed or `"pending"` `turn_changes` read yields `Unchanged` so
    /// cached `TurnEnd.changes` is never stripped on read failure.
    #[tokio::test]
    async fn turn_changes_outcome_leaves_cache_unchanged_on_error_or_pending() {
        let err_review: Arc<dyn tr::TurnReviewApi> =
            Arc::new(Wedged { changes_reply: Mutex::new(Some(Err(tr::ReviewError::new("boom")))), ..Wedged::default() });
        assert!(matches!(super::read_turn_changes_outcome(&err_review, "s1", "cp-1").await, super::TurnChangesOutcome::Unchanged));

        let pending: tr::Reply = serde_json::from_value(serde_json::json!({ "status": "pending", "checkpointId": "cp-1" })).unwrap();
        let pending_review: Arc<dyn tr::TurnReviewApi> = Arc::new(Wedged { changes_reply: Mutex::new(Some(Ok(pending))), ..Wedged::default() });
        assert!(matches!(super::read_turn_changes_outcome(&pending_review, "s1", "cp-1").await, super::TurnChangesOutcome::Unchanged));

        let missing: tr::Reply = serde_json::from_value(serde_json::json!({ "status": "missing", "checkpointId": "cp-1" })).unwrap();
        let missing_review: Arc<dyn tr::TurnReviewApi> = Arc::new(Wedged { changes_reply: Mutex::new(Some(Ok(missing))), ..Wedged::default() });
        assert!(matches!(super::read_turn_changes_outcome(&missing_review, "s1", "cp-1").await, super::TurnChangesOutcome::Missing));
    }

    #[tokio::test]
    async fn review_gate_notes_tool_dispatch_and_allows_first_call() {
        use mixdog_agent::env::GateCall;
        use mixdog_agent::env::GateDecision;
        use mixdog_agent::env::ToolGate;
        use std::sync::atomic::AtomicUsize;
        use std::sync::atomic::Ordering;

        struct DispatchSpy {
            dispatched: AtomicUsize,
            inner: Wedged,
        }

        #[async_trait]
        impl tr::TurnReviewApi for DispatchSpy {
            async fn record_call(&self, _: &str, _: &str, _: &str, _: Vec<tr::CallChange>) {}
            async fn record_tool_changes(&self, _: &str, _: &str, _: Vec<tr::CallChange>) {}
            fn take_call_diff(&self, _: &str) -> Option<String> {
                None
            }
            fn note_change(&self, _: Option<&[String]>) {}
            async fn begin_turn(&self, w: &str, s: &str, open: tr::TurnOpen) -> Option<tr::TurnToken> {
                self.inner.begin_turn(w, s, open).await
            }
            fn close_turn(&self, s: &str, c: &str) {
                self.inner.close_turn(s, c);
            }
            async fn complete_turn(&self, s: &str, e: Option<&tr::TurnToken>) -> bool {
                self.inner.complete_turn(s, e).await
            }
            fn begin_agent_review(&self, _: &str, _: &str, _: &str, _: &str) -> Option<Box<dyn tr::AgentReview>> {
                None
            }
            fn forget_session(&self, _: &str) {}
            async fn turn_review_diff(&self, _: &str, _: &str, _: tr::ReviewRead) -> tr::Reply {
                unimplemented!()
            }
            async fn turn_review_file_patch(&self, _: &str, _: &str, _: &str) -> tr::Reply {
                unimplemented!()
            }
            async fn session_review_diff(&self, _: &str, _: &str) -> tr::Reply {
                unimplemented!()
            }
            async fn session_review_file_patch(&self, _: &str, _: &str, _: &str, _: &str) -> tr::Reply {
                unimplemented!()
            }
            async fn revert_turn_review(&self, _: &str, _: &str, _: &str) -> Result<tr::Reply, tr::ReviewError> {
                unimplemented!()
            }
            async fn revert_turn_review_file(&self, _: &str, _: &str, _: &str, _: &str) -> Result<tr::Reply, tr::ReviewError> {
                unimplemented!()
            }
            async fn turn_changes(&self, _: &str, _: tr::ChangesRead) -> Result<tr::Reply, tr::ReviewError> {
                Ok(tr::Reply::new())
            }
            async fn revert_turn_changes(&self, _: &str, _: &str, _: Option<&str>, _: f64) -> Result<tr::Reply, tr::ReviewError> {
                unimplemented!()
            }
            async fn reapply_turn_changes(&self, _: &str, _: &str, _: Option<&str>, _: f64) -> Result<tr::Reply, tr::ReviewError> {
                unimplemented!()
            }
            async fn clear_change_history(&self, _: &str) -> Result<tr::Reply, tr::ReviewError> {
                unimplemented!()
            }
            fn note_turn_tool_dispatch(&self, _: &str, _: &str) {
                self.dispatched.fetch_add(1, Ordering::SeqCst);
            }
        }

        struct AllowGate;
        #[async_trait]
        impl ToolGate for AllowGate {
            async fn check_call(&self, _: &str, _: &GateCall) -> GateDecision {
                GateDecision::Allow
            }
        }

        mixdog_rt::testing::tokens();
        let spy = Arc::new(DispatchSpy { dispatched: AtomicUsize::new(0), inner: Wedged::default() });
        let snapshot = TurnSnapshot::new(spy.clone(), "s1", "cp-gate");
        snapshot.start("/work");
        let gate = super::ReviewGate::new(snapshot, Arc::new(AllowGate));
        let call = GateCall::new("shell", serde_json::json!({ "command": "echo hi" }));
        let decision = gate.check_call("call-1", &call).await;
        assert!(matches!(decision, GateDecision::Allow));
        assert_eq!(spy.dispatched.load(Ordering::SeqCst), 1, "ReviewGate::check_call must notify tool dispatch");
    }
}
