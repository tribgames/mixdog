use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::time::Duration;

use mixdog_core_api::domain::ext::{ExtCall, ExtFrame, ExtPool};
use mixdog_core_api::ids::ThreadId;
use mixdog_core_session::session::delegated_host::{Answer, CopyFor, Delegated};
use mixdog_core_session::session::runtime_hooks::RuntimeHooks;
use mixdog_rt::{CancellationToken, LaneToken as _, MaintenanceIo};

/// How long one sweep may hold its host call. In Node the listing ran in the core's own process and could not outlive it; here it
/// is a call to a worker, and a worker that takes the call and never answers would keep its slot for good. The bound is the one a
/// maintenance job gets (`mixdog-rt` `exec.rs`); when it passes, the call is dropped and the pool tells the worker to stop.
const SWEEP_LIMIT: Duration = Duration::from_secs(600);

/// Node's beginBoot sweeps on each runtime creation, not each worker launch.
pub(crate) struct OfficeStartup {
    inner: Arc<dyn RuntimeHooks>,
    pool: Arc<dyn ExtPool>,
    lane: MaintenanceIo,
    data_dir: PathBuf,
    sweeps: Arc<Sweeps>,
}

/// One sweep at a time, and none after one that did not finish: sessions starting together would each queue a host call for the
/// same idempotent listing, and a host that cannot start would log its failure at every session start where Node's swallowed
/// sweep logged nothing.
///
/// One value, so that a start can never begin a sweep between another one's failure and its end.
#[derive(Default)]
struct Sweeps(AtomicU8);

const IDLE: u8 = 0;
const RUNNING: u8 = 1;
const GIVEN_UP: u8 = 2;

impl Sweeps {
    /// Whether this start runs a sweep: only from idle.
    fn begin(&self) -> bool {
        self.0.compare_exchange(IDLE, RUNNING, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    fn end(&self, finished: bool) {
        self.0.store(if finished { IDLE } else { GIVEN_UP }, Ordering::Release);
    }
}

impl OfficeStartup {
    pub(crate) fn new(inner: Arc<dyn RuntimeHooks>, pool: Arc<dyn ExtPool>, lane: MaintenanceIo, data_dir: PathBuf) -> Arc<Self> {
        Arc::new(Self { inner, pool, lane, data_dir, sweeps: Arc::default() })
    }
}

/// Whether the host has anything to sweep. It is asked at every start, so a journal left behind while the core runs is seen by the next one;
/// only a folder that was read and holds none spares the call.
async fn has_journals(lane: MaintenanceIo, data_dir: PathBuf) -> bool {
    let read = lane.submit_wait(&CancellationToken::new(), move |proof| mixdog_office_base::journal::has_office_journals(proof, &data_dir)).await;
    let Ok(read) = read else { return true };
    !matches!(read.await, Ok(Ok(false)))
}

async fn sweep(pool: Arc<dyn ExtPool>, call: ExtCall) -> bool {
    let Ok(mut stream) = pool.call(call) else {
        return false;
    };
    while let Some(frame) = stream.next().await {
        // A host that could not start answers the queued call with an error (`mixdog-exthost` pool.rs `fail`): not a sweep.
        if let ExtFrame::Done(outcome) = frame {
            return outcome.is_ok();
        }
    }
    false
}

impl RuntimeHooks for OfficeStartup {
    fn started(&self, thread: &ThreadId, runtime: u64) {
        let sweeps = self.sweeps.clone();
        if sweeps.begin() {
            let (pool, lane, data_dir) = (self.pool.clone(), self.lane, self.data_dir.clone());
            let call = ExtCall {
                thread: thread.clone(),
                method: "office.sweepJournals".into(),
                params: serde_json::json!({ "dataDir": self.data_dir.to_string_lossy() }),
                paths: Vec::new(),
            };
            mixdog_rt::spawn("office-journal-sweep", mixdog_rt::TaskClass::Work, async move {
                #[cfg(test)]
                let thread = call.thread.clone();
                let swept = async move { !has_journals(lane, data_dir).await || sweep(pool, call).await };
                let finished = matches!(mixdog_rt::time::timeout(SWEEP_LIMIT, swept).await, Ok(true));
                sweeps.end(finished);
                #[cfg(test)]
                if finished {
                    let _ = completions().send(thread);
                }
            });
        }
        self.inner.started(thread, runtime);
    }

    fn stopped(&self, thread: &ThreadId, runtime: u64) {
        self.inner.stopped(thread, runtime);
    }

    fn question_asked(&self, asked: Delegated, copy_for: CopyFor) {
        self.inner.question_asked(asked, copy_for);
    }

    fn question_settled(&self, id: &str, result: &serde_json::Value) {
        self.inner.question_settled(id, result);
    }

    fn handed_question(&self, chat: &ThreadId, id: &str) -> Option<Answer> {
        self.inner.handed_question(chat, id)
    }
}

#[cfg(test)]
#[path = "office_startup_unit_tests.rs"]
mod tests;

#[cfg(test)]
pub(crate) fn completions() -> &'static tokio::sync::broadcast::Sender<ThreadId> {
    static EVENTS: std::sync::OnceLock<tokio::sync::broadcast::Sender<ThreadId>> = std::sync::OnceLock::new();
    EVENTS.get_or_init(|| tokio::sync::broadcast::channel(16).0)
}
