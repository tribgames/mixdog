use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use mixdog_core_api::ids::ThreadId;
use mixdog_core_run::run_host::progress::RunProgress;
use mixdog_services::task_reports::runtime_state::Dispatched;
use mixdog_services::task_reports::runtime_state::RuntimeEntry;
use mixdog_services::task_reports::runtime_state::RuntimeLiveness;
use serde_json::Value;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use tokio_util::sync::DropGuard;

#[must_use = "the run counts as live only while the guard lives"]
pub struct TurnLiveness {
    liveness: Arc<RuntimeLiveness>,
    id: String,
    /// Set under the lock when the guard drops, so a late update of the follower cannot bring the entry back.
    closed: Arc<Mutex<bool>>,
    _dispatched: Dispatched,
    /// Ends the follower when the guard drops: the progress sender it watches is the thread's, which outlives the run.
    _stop: DropGuard,
}

impl Drop for TurnLiveness {
    fn drop(&mut self) {
        let mut closed = self.closed.lock().unwrap_or_else(PoisonError::into_inner);
        *closed = true;
        self.liveness.remove_entry(&self.id);
    }
}

impl TurnLiveness {
    /// Counts `thread` as dispatched and publishes its entry; the entry's session record is
    /// [`RuntimeEntry::session_of`] `header`, `cancel` the run's controller.
    pub fn begin(
        liveness: &Arc<RuntimeLiveness>,
        thread: &ThreadId,
        header: &serde_json::Map<String, Value>,
        mut progress: watch::Receiver<RunProgress>,
        cancel: CancellationToken,
    ) -> Self {
        let id = thread.as_str().to_owned();
        let closed = Arc::new(Mutex::new(false));
        let session = RuntimeEntry::session_of(header);
        let publish = {
            let (liveness, id, closed) = (liveness.clone(), id.clone(), closed.clone());
            move |stage: Option<String>, cancel: &CancellationToken| {
                let closed = closed.lock().unwrap_or_else(PoisonError::into_inner);
                if !*closed {
                    liveness.set_entry(&id, RuntimeEntry { closed: false, controller_live: !cancel.is_cancelled(), stage, session: session.clone() });
                }
            }
        };
        publish(progress.borrow().stage(), &cancel);
        let stop = CancellationToken::new();
        let done = stop.clone();
        let watcher = mixdog_rt::spawn("turn-liveness", mixdog_rt::TaskClass::Work, async move {
            // Ends when the guard drops (the drive is over), or when the progress sender is gone.
            loop {
                tokio::select! {
                    _ = done.cancelled() => return,
                    changed = progress.changed() => {
                        if changed.is_err() {
                            return;
                        }
                    }
                }
                publish(progress.borrow().stage(), &cancel);
            }
        });
        drop(watcher);
        Self { liveness: liveness.clone(), _dispatched: liveness.dispatched(&id), id, closed, _stop: stop.drop_guard() }
    }
}
