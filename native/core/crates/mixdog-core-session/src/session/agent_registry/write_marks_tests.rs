//! The row writer of [`StoreWorkers`]: one queue per session, so a session held at its put holds no other session's
//! write or answer; one ledger of outcomes, which is all a flush answers from ([`StoreWorkers::marks`] tells progress
//! alone); a release applied to the session and on the map it was decided for and to no other; and the shutdown, which
//! puts what was accepted before it seals admission and settles at its cutoff what it could not put.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use mixdog_agent::agent_tool::host::ReleaseDone;
use mixdog_agent::agent_tool::host::ReleaseOutcome;
use mixdog_agent::agent_tool::host::ReleaseReceipt;
use mixdog_agent::agent_tool::host::ReleaseTarget;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_ports::ports::threads::Attempt;
use mixdog_core_ports::ports::threads::HeaderStored;
use mixdog_core_ports::ports::threads::HeaderWrite;
use mixdog_core_ports::ports::threads::Section;
use mixdog_core_ports::ports::threads::ThreadState;
use mixdog_tools::orch::util::PortError;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::Bound;
use super::StoreWorkers;
use super::WorkerStore;

const DEADLINE: std::time::Duration = std::time::Duration::from_secs(10);

/// Headers whose patches wait at a gate named by the session, or fail for the session `bad` or for a refused probe; the
/// patches applied, in order. As a journal: the journal each session is written to, the `worker` value its header
/// holds, and the operations whose record it holds.
#[derive(Default)]
struct GatedHeaders {
    gates: Mutex<Vec<(String, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>>,
    applied: Mutex<Vec<(String, Value)>>,
    /// The probes (`worker.probe`) whose write the store refuses.
    refused: Mutex<HashSet<String>>,
    /// The probes whose stored write is answered with an unknown outcome: `true` when its record landed after all.
    unknown: Mutex<HashMap<String, bool>>,
    /// The operations whose record the journal holds.
    recorded: Mutex<HashSet<String>>,
    /// The journal a session is written to when it is not its first (empty: none can be told).
    journals: Mutex<HashMap<String, String>>,
    /// Each session's `worker` value as its header holds it.
    held: Mutex<HashMap<String, Value>>,
    /// The sessions whose log cannot tell what became of an operation.
    unsettled: Mutex<HashSet<String>>,
    /// How often an operation's fate was asked for (`Attempt::Settle`).
    settles: AtomicUsize,
    /// How often the writer was asked what it holds.
    asked: AtomicUsize,
    /// How many releases were handed to the journal to be written (not the questions about one).
    submitted: AtomicUsize,
    /// Concurrent `patch_header` calls currently inside the fake, and the peak observed.
    in_flight: AtomicUsize,
    max_in_flight: AtomicUsize,
}

impl GatedHeaders {
    /// The next patch of `session` signals the first notify when it arrives and waits for the second.
    fn hold(&self, session: &str) -> (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
        let (arrived, go) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
        self.gates.lock().unwrap().push((session.to_owned(), arrived.clone(), go.clone()));
        (arrived, go)
    }

    fn journal(&self, session: &str) -> String {
        self.journals.lock().unwrap().get(session).cloned().unwrap_or_else(|| format!("log:{session}"))
    }

    fn applied(&self) -> Vec<(String, Value)> {
        self.applied.lock().unwrap().clone()
    }

    fn worker(&self, session: &str) -> Value {
        self.held.lock().unwrap().get(session).cloned().unwrap_or(Value::Null)
    }
}

fn probe_of(set: &Map<String, Value>) -> String {
    set.get("worker").and_then(|worker| worker.get("probe")).and_then(Value::as_str).unwrap_or_default().to_owned()
}

#[async_trait::async_trait]
impl ThreadState for GatedHeaders {
    async fn header(&self, thread: &ThreadId) -> Result<mixdog_store::schema::record::Header, PortError> {
        Ok(match self.worker(thread.as_str()) {
            Value::Null => Map::new(),
            worker => Map::from_iter([("worker".to_owned(), worker)]),
        })
    }
    async fn patch_header(&self, thread: &ThreadId, set: Map<String, Value>, _: Vec<String>) -> Result<(), PortError> {
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_in_flight.fetch_max(now, Ordering::SeqCst);
        struct Active<'a>(&'a AtomicUsize);
        impl Drop for Active<'_> {
            fn drop(&mut self) {
                self.0.fetch_sub(1, Ordering::SeqCst);
            }
        }
        let _active = Active(&self.in_flight);
        let gate = {
            let mut gates = self.gates.lock().unwrap();
            gates.iter().position(|(s, _, _)| s == thread.as_str()).map(|at| gates.remove(at))
        };
        if let Some((_, arrived, go)) = gate {
            arrived.notify_one();
            go.notified().await;
        }
        if thread.as_str() == "bad" || self.refused.lock().unwrap().contains(&probe_of(&set)) {
            return Err(PortError::Denied("the header store refused it".into()));
        }
        let worker = set.get("worker").cloned().unwrap_or(Value::Null);
        self.held.lock().unwrap().insert(thread.as_str().to_owned(), worker.clone());
        self.applied.lock().unwrap().push((thread.as_str().to_owned(), worker));
        Ok(())
    }
    async fn patch_header_at(
        &self,
        thread: &ThreadId,
        at: &mixdog_core_ports::ports::threads::RunFence,
        expect: Map<String, Value>,
        set: Map<String, Value>,
        unset: Vec<String>,
    ) -> Result<mixdog_core_ports::ports::threads::FencedPatch, PortError> {
        mixdog_core_ports::ports::threads::patch_at_rest(self, thread, at, expect, set, unset).await
    }
    async fn patch_header_if(
        &self,
        _: &ThreadId,
        _: Map<String, Value>,
        _: Map<String, Value>,
        _: Vec<String>,
    ) -> Result<Option<Map<String, Value>>, PortError> {
        Ok(None)
    }
    /// The journal's own answer, by the rule the session's actor holds: a write decided for another journal, or on a
    /// value the header no longer holds, is superseded and applied nowhere; an operation submitted again is answered
    /// by its record; a stored one leaves its record.
    async fn store_header(&self, thread: &ThreadId, write: HeaderWrite) -> HeaderStored {
        if write.incarnation != self.journal(thread.as_str()) {
            return HeaderStored::Superseded("the session's journal is another one".into());
        }
        let recorded = self.recorded.lock().unwrap().contains(&write.operation);
        match write.attempt {
            Attempt::Settle => {
                self.settles.fetch_add(1, Ordering::SeqCst);
                let gate = {
                    let mut gates = self.gates.lock().unwrap();
                    let name = format!("settle:{}", thread.as_str());
                    gates.iter().position(|(s, _, _)| *s == name).map(|at| gates.remove(at))
                };
                if let Some((_, arrived, go)) = gate {
                    arrived.notify_one();
                    go.notified().await;
                }
                return if self.unsettled.lock().unwrap().contains(thread.as_str()) {
                    HeaderStored::Indeterminate("the log cannot tell".into())
                } else if recorded {
                    HeaderStored::Stored
                } else {
                    HeaderStored::Refused("the journal holds no record of the operation".into())
                };
            }
            Attempt::Replay if recorded => return HeaderStored::Stored,
            Attempt::Replay | Attempt::First => {}
        }
        self.submitted.fetch_add(1, Ordering::SeqCst);
        let before = self.worker(thread.as_str());
        if write.expect.get("worker").is_some_and(|expected| *expected != before) {
            return HeaderStored::Superseded("the header holds another value".into());
        }
        let probe = probe_of(&write.set);
        if let Err(error) = self.patch_header(thread, write.set, write.unset).await {
            return HeaderStored::Refused(format!("{error:?}"));
        }
        if let Some(landed) = self.unknown.lock().unwrap().remove(&probe) {
            if landed {
                self.recorded.lock().unwrap().insert(write.operation);
            } else {
                self.applied.lock().unwrap().pop();
                self.held.lock().unwrap().insert(thread.as_str().to_owned(), before);
            }
            return HeaderStored::Indeterminate("the append's outcome is unknown".into());
        }
        self.recorded.lock().unwrap().insert(write.operation);
        HeaderStored::Stored
    }
    fn log_identity(&self, thread: &ThreadId) -> Option<String> {
        Some(self.journal(thread.as_str())).filter(|journal| !journal.is_empty())
    }
    /// What this journal's writer holds: the `worker` value its last applied patch left.
    async fn held_fields(&self, thread: &ThreadId, keys: &'static [&'static str]) -> Result<Map<String, Value>, PortError> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let gate = {
            let mut gates = self.gates.lock().unwrap();
            let name = format!("held:{}", thread.as_str());
            gates.iter().position(|(s, _, _)| *s == name).map(|at| gates.remove(at))
        };
        if let Some((_, arrived, go)) = gate {
            arrived.notify_one();
            go.notified().await;
        }
        Ok(keys.iter().map(|key| ((*key).to_owned(), if *key == "worker" { self.worker(thread.as_str()) } else { Value::Null })).collect())
    }
    async fn publish(&self, _: &ThreadId, _: Section) -> Result<(), PortError> {
        Ok(())
    }
}

async fn workers(headers: Arc<impl ThreadState + 'static>) -> (tempfile::TempDir, StoreWorkers) {
    let dir = tempfile::tempdir().expect("temp dir");
    let tokens = mixdog_rt::testing::tokens();
    let root = dir.path().to_owned();
    let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
        mixdog_store::sqlite::SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
    })
    .expect("lane")
    .await
    .expect("job ran")
    .expect("index");
    let (state, _) =
        mixdog_store::state::CoreState::open(tokens.sqlite_writer_thread, tokens.interactive_io, &dir.path().join("core.sqlite")).expect("core state");
    (dir, StoreWorkers::new(index, headers, tokens.interactive_io, Arc::new(super::KeptRows::new(state))))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_barrier_waits_for_the_writes_before_it_and_not_the_later_ones() {
    let headers = Arc::new(GatedHeaders::default());
    let (_dir, workers) = workers(headers.clone()).await;
    let (before_arrived, before_go) = headers.hold("before");
    let (after_arrived, _after_held) = headers.hold("after");

    workers.write("before", Some(Map::new()));
    tokio::time::timeout(DEADLINE, before_arrived.notified()).await.expect("the earlier patch did not start within 10 s");
    let mark = workers.marks().accepted();
    let mut settled = Box::pin(workers.marks().reached(mark));
    assert!(futures::poll!(settled.as_mut()).is_pending(), "the patch from before the barrier is still held");

    // A write after the barrier, of another session: its patch starts while the earlier session's is held, and is held for good.
    workers.write("after", None);
    tokio::time::timeout(DEADLINE, after_arrived.notified()).await.expect("the later patch did not start within 10 s of a held session");
    before_go.notify_one();
    let answer = tokio::time::timeout(DEADLINE, settled).await.expect("the barrier did not answer within 10 s although the earlier patch was applied");
    assert_eq!(answer, Ok(()));
    assert_eq!(workers.marks().committed(), mark, "the later write was still open when the barrier answered");
}

/// The flush's error is the ledger's. The marks tell that the write is closed and nothing of what became of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_write_before_the_flush_is_its_error_and_only_progress_to_the_marks() {
    let (_dir, workers) = workers(Arc::new(GatedHeaders::default())).await;
    workers.write("bad", None);
    let error = within("the flush", workers.settled()).await.expect_err("the failed patch is the flush's error");
    assert!(error.starts_with("the agent index: write 1, accepted before the barrier, failed: the worker row of bad"), "{error}");
    assert_eq!(within("the marks", workers.marks().reached(1)).await, Ok(()), "the marks keep no failure of this store");
}

fn released(probe: &str) -> Map<String, Value> {
    json!({ "releasedAt": "2026-11-06T00:00:00.000Z", "probe": probe }).as_object().cloned().expect("an object")
}

fn row(probe: &str) -> Map<String, Value> {
    json!({ "status": "idle", "probe": probe }).as_object().cloned().expect("an object")
}

/// The receipt the registry makes of a release of `released(probe)` decided now on `prior`: bound to what the store
/// names for the session at this moment.
fn receipt(workers: &StoreWorkers, session: &str, probe: &str, prior: Option<Map<String, Value>>) -> ReleaseReceipt {
    let Bound { target, incarnation, .. } = WorkerStore::bound(workers, session).expect("the store names the session");
    ReleaseReceipt {
        session_id: session.to_owned(),
        incarnation,
        prior,
        operation: format!("worker-release:{session}:{probe}"),
        tag: None,
        turn: None,
        revision: 0,
        target,
        released: released(probe),
    }
}

/// A first release of a session that has no map yet.
fn release(workers: &StoreWorkers, session: &str, probe: &str) -> ReleaseDone {
    release_on(workers, session, probe, None)
}

/// A first release of `session`, decided on `prior`.
fn release_on(workers: &StoreWorkers, session: &str, probe: &str, prior: Option<Map<String, Value>>) -> ReleaseDone {
    workers.release(&receipt(workers, session, probe, prior), false)
}

async fn within<T>(what: &str, wait: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(DEADLINE, wait).await.unwrap_or_else(|_| panic!("{what} did not happen within 10 s"))
}

/// The writes are ordered per session: while session `a` is held at its put, session `b`'s release is put and answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_held_at_its_put_holds_no_other_sessions_release_or_answer() {
    let headers = Arc::new(GatedHeaders::default());
    let (_dir, workers) = workers(headers.clone()).await;
    let (a_arrived, a_go) = headers.hold("a");
    let a = release(&workers, "a", "a");
    within("a's put", a_arrived.notified()).await;

    let b = release(&workers, "b", "b");
    assert_eq!(within("b's answer while a is held", b.outcome()).await, ReleaseOutcome::Stored);
    assert_eq!(a.now(), None, "a is still at its put");
    assert_eq!(headers.applied(), [("b".to_owned(), Value::Object(released("b")))]);
    assert_eq!(workers.marks().check(2), None, "a's write is open");

    a_go.notify_one();
    assert_eq!(within("a's answer", a.outcome()).await, ReleaseOutcome::Stored);
    assert_eq!(within("the flush", workers.settled()).await, Ok(()));
}

/// The session directory's shutdown (`RowWrites`): its flush stops header admission, and at its cutoff a header write a
/// flush that overran left queued is answered refused there and then, not when the write ahead of it returns. None is
/// put from then on and none opens a session. The kept table needs no session and is written until the writer itself
/// shuts down.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn from_the_directorys_flush_on_a_header_write_is_refused_and_the_tables_are_still_written() {
    use crate::session::RowWrites;
    let headers = Arc::new(GatedHeaders::default());
    let (_dir, workers) = workers(headers.clone()).await;
    let (arrived, go) = headers.hold("a");
    let first = json!({ "status": "idle" }).as_object().cloned().unwrap();
    workers.write("a", Some(first.clone()));
    within("the first write's put", arrived.notified()).await;
    let queued = release_on(&workers, "a", "a", Some(first.clone()));

    let mut drain = Box::pin(RowWrites::drain(&workers));
    assert!(futures::poll!(drain.as_mut()).is_pending(), "the flush waits for what was accepted");
    let accepted = workers.marks().accepted();
    let sealed = release(&workers, "b", "b");
    assert!(matches!(sealed.now(), Some(ReleaseOutcome::Refused(_))), "no header release joins the flush: {:?}", sealed.now());

    // The flush overran: the directory goes on to drain its slots.
    drop(drain);
    RowWrites::headers_closed(&workers);
    let left = queued.now();
    assert!(matches!(&left, Some(ReleaseOutcome::Refused(why)) if why.contains("shutting down")), "settled at the cutoff, with a's put still held: {left:?}");
    go.notify_one();
    let late = release(&workers, "c", "c");
    assert!(matches!(late.now(), Some(ReleaseOutcome::Refused(_))), "{:?}", late.now());
    workers.write("c", None);
    assert_eq!(workers.marks().accepted(), accepted, "no header write was accepted from the flush on");

    WorkerStore::keep(&workers, "k", Some(released("k")));
    assert_eq!(workers.marks().accepted(), accepted + 1, "the kept table still takes writes");
    let _ = within("the kept write", workers.settled()).await;
    let kept = within("the kept maps", WorkerStore::worker_maps(&workers)).await.expect("the maps");
    assert!(kept.contains(&("k".to_owned(), released("k"))), "{kept:?}");
    let _ = within("the shutdown", workers.shutdown()).await;
    assert_eq!(headers.applied(), [("a".to_owned(), Value::Object(first))], "the headers were asked for nothing more");
    WorkerStore::keep(&workers, "k2", Some(released("k2")));
    assert_eq!(workers.marks().accepted(), accepted + 1, "the shutdown sealed the tables too");
}

/// The cutoff of a shutdown whose drain overran, with one session blocked and one healthy. The healthy session's
/// release was drained and stored before the cutoff. Of the blocked session, the release that was never submitted is
/// refused at the cutoff, and the one at its put, which may have reached its journal, is indeterminate: neither waits
/// for the put, which never returns here until the test lets it, and what it returns then answers nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn at_the_cutoff_a_blocked_sessions_releases_are_settled_and_a_healthy_sessions_was_stored() {
    use crate::session::RowWrites;
    let headers = Arc::new(GatedHeaders::default());
    let (_dir, workers) = workers(headers.clone()).await;
    let (a_arrived, a_go) = headers.hold("a");
    let submitted = release(&workers, "a", "a1");
    within("a's put", a_arrived.notified()).await;
    let unsubmitted = release_on(&workers, "a", "a2", Some(released("a1")));
    let healthy = release(&workers, "b", "b");

    let mut drain = Box::pin(RowWrites::drain(&workers));
    assert!(futures::poll!(drain.as_mut()).is_pending(), "the drain waits on the blocked session");
    assert_eq!(within("b stored", healthy.outcome()).await, ReleaseOutcome::Stored, "the healthy session drained while the other was blocked");
    assert!(futures::poll!(drain.as_mut()).is_pending(), "the drain still waits on the blocked session after the healthy one finished");
    drop(drain);
    assert_eq!((submitted.now(), unsubmitted.now()), (None, None), "nothing of the blocked session is answered before the cutoff");

    RowWrites::headers_closed(&workers);
    let (at_put, queued) = (submitted.now(), unsubmitted.now());
    assert!(matches!(&at_put, Some(ReleaseOutcome::Indeterminate(why)) if why.contains("not known")), "submitted, outcome unknown: {at_put:?}");
    assert!(matches!(&queued, Some(ReleaseOutcome::Refused(why)) if why.contains("shutting down")), "provably not submitted: {queued:?}");
    assert_eq!(headers.applied(), [("b".to_owned(), Value::Object(released("b")))], "the stores agree: b's release alone is there");
    let flushed = within("the flush", workers.settled()).await;
    assert!(flushed.as_ref().is_err_and(|error| error.contains("the worker row of a")), "the stop step logs what was not stored: {flushed:?}");

    // The blocked put returns at last: it answers nothing, and the writer can be joined.
    a_go.notify_one();
    let _ = within("the shutdown", workers.shutdown()).await;
    assert!(matches!(submitted.now(), Some(ReleaseOutcome::Indeterminate(_))), "the cutoff's answer stands: {:?}", submitted.now());
    assert!(matches!(unsubmitted.now(), Some(ReleaseOutcome::Refused(_))));
}

/// A shutdown seals admission and then drains: a release accepted behind a write still at its put, so not started when
/// the shutdown begins, is put before the shutdown ends, in its session's order; what is written after the seal is
/// refused and numbered nowhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shutdown_puts_a_release_accepted_and_not_started_and_then_admits_nothing() {
    let headers = Arc::new(GatedHeaders::default());
    let (_dir, workers) = workers(headers.clone()).await;
    let (arrived, go) = headers.hold("a");
    let first = json!({ "status": "idle" }).as_object().cloned().unwrap();
    workers.write("a", Some(first.clone()));
    within("the first write's put", arrived.notified()).await;
    let queued = release_on(&workers, "a", "a", Some(first.clone()));

    let mut stop = Box::pin(workers.shutdown());
    assert!(futures::poll!(stop.as_mut()).is_pending(), "the shutdown waits for what was accepted");
    assert_eq!(queued.now(), None, "the release is queued, not started");
    let accepted = workers.marks().accepted();
    let late = release(&workers, "late", "late");
    assert!(matches!(late.now(), Some(ReleaseOutcome::Refused(_))), "admission is sealed: {:?}", late.now());
    workers.write("late", None);
    assert_eq!(workers.marks().accepted(), accepted, "nothing is accepted after the seal");

    go.notify_one();
    assert_eq!(within("the shutdown", stop).await, Ok(()));
    assert_eq!(queued.now(), Some(ReleaseOutcome::Stored), "the queued release was put before the shutdown ended");
    assert_eq!(headers.applied(), [("a".to_owned(), Value::Object(first)), ("a".to_owned(), Value::Object(released("a")))]);
}

/// A release is bound, where it is decided, to the journal its session has then, and the target applies it to no
/// other: the session is replaced under the same id while the release waits behind a write, and the release is
/// answered superseded with nothing written. A session the store can tell no journal for is named by nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_release_queued_for_a_session_that_was_replaced_before_its_put_writes_nothing() {
    let headers = Arc::new(GatedHeaders::default());
    let (_dir, workers) = workers(headers.clone()).await;
    let (arrived, go) = headers.hold("a");
    workers.write("a", Some(row("w0")));
    within("the first write's put", arrived.notified()).await;
    let old = receipt(&workers, "a", "old", Some(row("w0")));
    assert_eq!((old.target, old.incarnation.as_str()), (ReleaseTarget::Header, "log:a"), "bound to the journal it was decided for");
    let queued = workers.release(&old, false);

    headers.journals.lock().unwrap().insert("a".to_owned(), "log:a2".to_owned());
    go.notify_one();
    let outcome = within("the release's answer", queued.outcome()).await;
    assert!(matches!(&outcome, ReleaseOutcome::Superseded(_)), "{outcome:?}");
    assert_eq!(headers.applied(), [("a".to_owned(), Value::Object(row("w0")))], "the new session was not patched by id");
    // Submitted again, it is still the operation it was, for the journal it was decided for.
    let again = within("the same release again", workers.release(&old, true).outcome()).await;
    assert!(matches!(&again, ReleaseOutcome::Superseded(_)), "never rebound to the journal the session has now: {again:?}");

    let next = receipt(&workers, "a", "new", Some(row("w0")));
    assert_eq!(next.incarnation, "log:a2");
    assert_eq!(within("the next release", workers.release(&next, false).outcome()).await, ReleaseOutcome::Stored);

    headers.journals.lock().unwrap().insert("nowhere".to_owned(), String::new());
    assert_eq!(WorkerStore::bound(&workers, "nowhere"), None, "a session of unknown identity is bound to nothing");
}

/// A release that was decided on a map its header no longer holds writes nothing, the first time or again: a newer
/// binding is not overwritten by an older release, and a release whose record the journal holds is answered by that
/// record, whatever the header holds now.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_release_writes_only_over_the_map_it_was_decided_on() {
    let headers = Arc::new(GatedHeaders::default());
    let (_dir, workers) = workers(headers.clone()).await;
    workers.write("a", Some(row("w0")));
    within("the row", workers.settled()).await.expect("stored");
    let stored = receipt(&workers, "a", "r1", Some(row("w0")));
    assert_eq!(within("the release", workers.release(&stored, false).outcome()).await, ReleaseOutcome::Stored);
    let never = receipt(&workers, "a", "r2", Some(row("w0")));

    // A newer binding of the session.
    workers.write("a", Some(row("newer")));
    within("the newer row", workers.settled()).await.expect("stored");
    let first = within("a first release on the older map", workers.release(&never, false).outcome()).await;
    assert!(matches!(&first, ReleaseOutcome::Superseded(_)), "{first:?}");
    let again = within("the same again", workers.release(&never, true).outcome()).await;
    assert!(matches!(&again, ReleaseOutcome::Superseded(_)), "{again:?}");
    assert_eq!(within("the stored one again", workers.release(&stored, true).outcome()).await, ReleaseOutcome::Stored, "answered by its own record");
    assert_eq!(headers.worker("a"), Value::Object(row("newer")), "the newer binding stands");
}

/// A release of unknown outcome does not strand its session. The mark it leaves carries its own operation, and the
/// session's next header operation settles it first: in a new queue task, after the first one retired, and with no
/// ordinary write in between. Only while it still cannot be told is the release behind it answered, unsubmitted, as
/// indeterminate on its own receipt. Once told, a release decided on what the session then holds is stored, whether
/// the lost one turns out committed or not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_release_of_unknown_outcome_is_settled_by_its_sessions_next_operation_whichever_task_runs_it() {
    let headers = Arc::new(GatedHeaders::default());
    let (_dir, workers) = workers(headers.clone()).await;
    for (session, landed) in [("a", false), ("b", true)] {
        let probe = format!("lost-{session}");
        headers.unknown.lock().unwrap().insert(probe.clone(), landed);
        headers.unsettled.lock().unwrap().insert(session.to_owned());
        let lost = within("the lost release", release(&workers, session, &probe).outcome()).await;
        assert!(matches!(lost, ReleaseOutcome::Indeterminate(_)), "{lost:?}");
        // The queue that put it has nothing more and retires; the flush sees the session idle.
        assert!(within("the flush", workers.settled()).await.is_err());
        let settled_state = landed.then(|| released(&probe));

        // Still not to be told: the release behind it is not submitted, and says so itself.
        let submitted = headers.submitted.load(Ordering::SeqCst);
        let held = receipt(&workers, session, "held", settled_state.clone());
        let answer = within("the release behind it", workers.release(&held, false).outcome()).await;
        assert!(matches!(&answer, ReleaseOutcome::Indeterminate(why) if why.contains("cannot be settled")), "its own receipt: {answer:?}");
        assert_eq!(headers.submitted.load(Ordering::SeqCst), submitted, "nothing was submitted");

        // The log can tell now. No ordinary write comes: the next release settles the lost one first, by its operation.
        headers.unsettled.lock().unwrap().clear();
        let settles = headers.settles.load(Ordering::SeqCst);
        assert_eq!(within("the held release again", workers.release(&held, true).outcome()).await, ReleaseOutcome::Stored);
        assert_eq!(headers.settles.load(Ordering::SeqCst), settles + 1, "the lost operation was asked for once");
        assert_eq!(headers.worker(session), Value::Object(released("held")));

        // Settled: the one after asks for nothing more of it.
        assert_eq!(within("the next release", release_on(&workers, session, "next", Some(released("held"))).outcome()).await, ReleaseOutcome::Stored);
        assert_eq!(headers.settles.load(Ordering::SeqCst), settles + 1, "nothing is left to settle");
    }
}
