//! The one listener of the agent status signals:
//! every source that may change what `getStatus` answers asks the owner's thread to re-read its
//! agents (`SessionDirectory::agent_activity` for a named owner, `status_may_have_changed` for the
//! others), which publishes `thread/agents/updated`
//! only when the lists differ. Nothing polls.
//!
//! A background task added or finished names its
//! owner, and only that owner re-reads; every other source (an approval wait changing, a
//! worker-index write, a session record reloaded, a role's watchdog policy resolved) reaches every
//! loaded owner, but a record of usage figures alone, which reaches those it can show for. Only a
//! named owner's idle clock starts over.

use std::sync::Arc;

use mixdog_core_api::ids::ThreadId;
use mixdog_core_session::session::agent_activity::SignalHolds;
use mixdog_core_session::session::agent_registry::signals::StatusSignals;
use tokio::sync::Notify;

use super::compose_parts::LateDirectory;

/// Where the signal lands: the loaded threads and their re-read.
pub trait ActivitySink: Send + Sync {
    fn loaded(&self) -> Vec<ThreadId>;
    /// A job of `owner` was added or finished: it re-reads, and its idle clock starts over.
    fn agent_activity(&self, owner: &str);
    /// A source that names no session reached `thread`: it re-reads, its idle clock left as it is.
    fn status_may_have_changed(&self, thread: &str);
    /// The usage figures of `session` moved: the threads whose status they may show re-read.
    fn session_figures(&self, session: &str);
}

impl ActivitySink for LateDirectory {
    /// Before the directory is bound nothing is loaded, so a signal reaches nobody (an owner that
    /// is not loaded hears nothing, as in Node with no runtime).
    fn loaded(&self) -> Vec<ThreadId> {
        self.directory().map(|directory| directory.loaded_ids()).unwrap_or_default()
    }

    fn agent_activity(&self, owner: &str) {
        if let Some(directory) = self.directory() {
            directory.agent_activity(owner);
        }
    }

    fn status_may_have_changed(&self, thread: &str) {
        if let Some(directory) = self.directory() {
            directory.status_may_have_changed(thread);
        }
    }

    fn session_figures(&self, session: &str) {
        if let Some(directory) = self.directory() {
            directory.session_figures(session);
        }
    }
}

/// Cancels the agent jobs a session started, by session id.
pub type CancelJobs = Arc<dyn Fn(&str) + Send + Sync>;

pub struct AgentActivity {
    sink: Arc<dyn ActivitySink>,
    /// Woken by every signal, loaded owners or not: the `agentPool` section re-lists on it.
    changed: Arc<Notify>,
    /// The sessions a batch of changes holds the signals of (`AgentSignals::hold`): their records and row writes reach
    /// no thread while held, and the batch's end reaches every one once.
    holds: Arc<SignalHolds>,
    /// Cancels the agent jobs a session started (`cancelBackgroundTasks({ surface: 'agent', callerSessionId, reason })`); bound
    /// once the job board exists, which is built over this listener.
    cancel_jobs: std::sync::OnceLock<CancelJobs>,
}

impl AgentActivity {
    pub fn new(sink: Arc<dyn ActivitySink>) -> Arc<Self> {
        Arc::new(Self { sink, changed: Arc::new(Notify::new()), holds: Arc::default(), cancel_jobs: std::sync::OnceLock::new() })
    }

    /// Binds the cancel of a session's agent jobs; a second bind is refused.
    pub fn bind_cancel_jobs(&self, cancel: CancelJobs) -> Result<(), CancelJobs> {
        self.cancel_jobs.set(cancel)
    }

    /// The wake of the `agentPool` section: one permit however many signals arrived since it was last awaited.
    pub fn changed(&self) -> Arc<Notify> {
        self.changed.clone()
    }

    /// A source that names the session it concerns: `emitSessionActivityChange(ownerSessionId)` of a
    /// background task added or finished (`JobBoard::new`'s `on_change`).
    pub fn owner(&self, owner: &str) {
        self.sink.agent_activity(owner);
        self.changed.notify_one();
    }

    /// A source with no owner of its own: `registry.onWorkerRowsChange`, `sessionRecords.onChange`,
    /// `onSessionApprovalWaitChange`, `onRolePolicyResolved`.
    pub fn everyone(&self) {
        reach_everyone(&*self.sink, &self.changed);
    }

    /// [`Self::everyone`] for a source that names `session`, unless a batch holds its signals.
    fn everyone_unless_held(&self, session: &str) {
        if !self.holds.defer(session) {
            self.everyone();
        }
    }

    /// The registry's emitter (`StoreWorkers::bind_signals`) reaches the same listener.
    pub fn signals(self: &Arc<Self>) -> Arc<dyn StatusSignals> {
        self.clone()
    }

    /// `JobBoard::new(clock, notifier, Some(listener))`.
    pub fn name_listener(self: &Arc<Self>) -> Arc<dyn Fn(&str) + Send + Sync> {
        let this = Arc::clone(self);
        Arc::new(move |owner| this.owner(owner))
    }
}

fn reach_everyone(sink: &dyn ActivitySink, changed: &Notify) {
    for thread in sink.loaded() {
        sink.status_may_have_changed(thread.as_str());
    }
    changed.notify_one();
}

/// The worker-index write (`registry.onWorkerRowsChange`) names no owner to Node's listener either.
impl StatusSignals for AgentActivity {
    fn worker_rows(&self, session: &str) {
        self.everyone_unless_held(session);
    }

    fn hold(&self, sessions: &[String]) -> Box<dyn Send> {
        mixdog_core_session::session::agent_activity::AgentSignals::hold(self, sessions)
    }

    /// A Lead pool row is no agent's status: the pool re-lists, no thread re-reads.
    fn lead_rows(&self, _session: &str) {
        self.changed.notify_one();
    }
}

/// The session actor's sources (`SessionDeps.agent_signals`). Node's listeners of both ignore the
/// session (`statusMayHaveChanged()` re-reads every scope): an approval a worker waits on shows in
/// its Lead's status, so its own thread is not the one to tell.
impl mixdog_core_session::session::agent_activity::AgentSignals for AgentActivity {
    fn approval_wait(&self, _session: &str) {
        self.everyone();
    }

    fn session_record(&self, session: &str) {
        self.everyone_unless_held(session);
    }

    /// The figures show in the pool, and in the status of the threads the directory picks.
    fn session_figures(&self, session: &str) {
        if !self.holds.defer(session) {
            self.sink.session_figures(session);
            self.changed.notify_one();
        }
    }

    fn agent_turn_aborted(&self, session: &str) {
        if let Some(cancel) = self.cancel_jobs.get() {
            cancel(session);
        }
    }

    fn hold(&self, sessions: &[String]) -> Box<dyn Send> {
        let (sink, changed) = (self.sink.clone(), self.changed.clone());
        Box::new(self.holds.hold(sessions, move || reach_everyone(&*sink, &changed)))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    struct Sink(Vec<&'static str>, Mutex<Vec<String>>);

    impl ActivitySink for Sink {
        fn loaded(&self) -> Vec<ThreadId> {
            self.0.iter().map(|id| ThreadId::from(*id)).collect()
        }

        fn agent_activity(&self, owner: &str) {
            self.1.lock().unwrap().push(owner.to_owned());
        }

        fn status_may_have_changed(&self, thread: &str) {
            self.1.lock().unwrap().push(format!("{thread}?"));
        }

        fn session_figures(&self, session: &str) {
            self.1.lock().unwrap().push(format!("{session}#"));
        }
    }

    /// The named owner hears a job's signal (and its idle clock starts over); every loaded thread hears an unnamed one as
    /// a status re-read alone (`x?`).
    #[test]
    fn a_named_source_reaches_its_owner_and_an_unnamed_one_every_loaded_thread() {
        let sink = Arc::new(Sink(vec!["a", "b"], Mutex::default()));
        let activity = AgentActivity::new(sink.clone());
        (activity.name_listener())("b");
        activity.everyone();
        assert_eq!(*sink.1.lock().unwrap(), ["b", "a?", "b?"]);
    }
}
