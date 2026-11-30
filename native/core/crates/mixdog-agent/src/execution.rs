//! Whose progress a tool's reports are. An execution of a call reports as the turn's from its start until it is over, and
//! a scope ends the executions begun through it once their calls are no longer the turn's, whether their tools still run.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use mixdog_core_api::domain::tool::ProgressSink;
use mixdog_core_api::domain::tool::ToolProgress;
use tokio_util::sync::CancellationToken;

/// One execution of a call ([`ProgressSink::execution_started`]), over when this is dropped: its tool returned, or what
/// ran it was left.
pub(crate) struct Execution {
    id: u64,
    sink: Arc<dyn ProgressSink>,
}

impl Execution {
    pub(crate) fn start(sink: &Arc<dyn ProgressSink>, call: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        sink.execution_started(id, call);
        Self { id, sink: Arc::clone(sink) }
    }

    /// What its tool reports through. A tool that keeps it past the execution reports nothing through it.
    pub(crate) fn reports(&self) -> Arc<dyn ProgressSink> {
        Arc::new(Reports { id: self.id, sink: Arc::clone(&self.sink) })
    }
}

impl Drop for Execution {
    fn drop(&mut self) {
        self.sink.execution_ended(self.id);
    }
}

struct Reports {
    id: u64,
    sink: Arc<dyn ProgressSink>,
}

impl ProgressSink for Reports {
    fn progress(&self, progress: ToolProgress) {
        self.sink.execution_progress(self.id, progress);
    }
}

/// The executions begun through it and still under way, by their calls: it ends those of a call, or all of them, while
/// their tools run on, and takes nothing more of an execution it ended.
pub(crate) struct ReportScope {
    sink: Arc<dyn ProgressSink>,
    /// The run whose calls report here: once it is cancelled no call is its, and nothing more is taken.
    cancel: Option<CancellationToken>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Each execution under way with its call.
    under_way: Vec<(u64, String)>,
    /// The calls let go: no execution of theirs begins here.
    let_go: Vec<String>,
    closed: bool,
}

impl ReportScope {
    pub(crate) fn over(sink: Arc<dyn ProgressSink>) -> Arc<Self> {
        Arc::new(Self { sink, cancel: None, state: Mutex::default() })
    }

    // Everything is told on under the lock: a start or a report told after its end would outlast it.
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn open(&self, state: &State) -> bool {
        !state.closed && !self.cancel.as_ref().is_some_and(CancellationToken::is_cancelled)
    }

    fn end_where(&self, state: &mut State, ends: impl Fn(&str) -> bool) {
        state.under_way.retain(|(execution, call)| {
            let ends = ends(call);
            if ends {
                self.sink.execution_ended(*execution);
            }
            !ends
        });
    }

    /// The executions of `call` under way are no longer its: one that begins later is.
    pub(crate) fn end_call(&self, call: &str) {
        self.end_where(&mut self.state(), |of| of == call);
    }

    /// `call` is no longer the turn's: its executions under way end, and none of it begins.
    pub(crate) fn let_go(&self, call: &str) {
        let mut state = self.state();
        state.let_go.push(call.to_owned());
        self.end_where(&mut state, |of| of == call);
    }

    /// No call is the scope's any more: every execution under way ends, and none begins.
    pub(crate) fn close(&self) {
        let mut state = self.state();
        state.closed = true;
        self.end_where(&mut state, |_| true);
    }
}

impl ProgressSink for ReportScope {
    fn progress(&self, progress: ToolProgress) {
        let state = self.state();
        if self.open(&state) {
            self.sink.progress(progress);
        }
    }

    fn execution_started(&self, execution: u64, call: &str) {
        let mut state = self.state();
        if self.open(&state) && !state.let_go.iter().any(|gone| gone == call) {
            state.under_way.push((execution, call.to_owned()));
            self.sink.execution_started(execution, call);
        }
    }

    fn execution_progress(&self, execution: u64, progress: ToolProgress) {
        let state = self.state();
        if self.open(&state) && state.under_way.iter().any(|(under_way, _)| *under_way == execution) {
            self.sink.execution_progress(execution, progress);
        }
    }

    fn execution_ended(&self, execution: u64) {
        let mut state = self.state();
        if let Some(at) = state.under_way.iter().position(|(under_way, _)| *under_way == execution) {
            state.under_way.remove(at);
            self.sink.execution_ended(execution);
        }
    }
}

/// The scope of a run's step under way (a request's streamed calls and the batch that takes them), closed when the step
/// is over, the run is dropped or the run is cancelled, whatever the run still waits on then.
pub(crate) struct Step {
    scope: Arc<ReportScope>,
    /// Closes the scope at the cancel.
    at_cancel: tokio::task::AbortHandle,
}

impl Step {
    pub(crate) fn over(sink: &Arc<dyn ProgressSink>, cancel: &CancellationToken) -> Self {
        let scope = Arc::new(ReportScope { sink: Arc::clone(sink), cancel: Some(cancel.clone()), state: Mutex::default() });
        let (closes, cancel) = (Arc::clone(&scope), cancel.clone());
        let at_cancel = mixdog_rt::spawn("agent.step", mixdog_rt::TaskClass::Work, async move {
            cancel.cancelled().await;
            closes.close();
        })
        .abort_handle();
        Self { scope, at_cancel }
    }

    /// What the step's calls report through.
    pub(crate) fn sink(&self) -> Arc<dyn ProgressSink> {
        self.scope.clone()
    }

    /// [`ReportScope::end_call`].
    pub(crate) fn end_call(&self, call: &str) {
        self.scope.end_call(call);
    }
}

impl Drop for Step {
    fn drop(&mut self) {
        self.at_cancel.abort();
        self.scope.close();
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::mock::ExecutionSeen;
    use mixdog_core_api::domain::mock::MockExecutions;

    use super::*;

    /// A cancelled run waits on none of its calls, though it may be a while before it is left: what a tool of its step
    /// reports from the cancel on is not taken, and what it reported before is no longer under way, with the tool still
    /// running and the step still held.
    #[tokio::test]
    async fn a_cancelled_runs_step_takes_no_report_and_ends_what_was_under_way() {
        mixdog_rt::testing::tokens();
        let seen = Arc::new(MockExecutions::default());
        let sink: Arc<dyn ProgressSink> = seen.clone();
        let cancel = CancellationToken::new();
        let step = Step::over(&sink, &cancel);
        let execution = Execution::start(&step.sink(), "c1");
        let reports = execution.reports();
        reports.progress(ToolProgress::Stage("before".into()));
        assert_eq!(seen.under_way().len(), 1);
        cancel.cancel();
        reports.progress(ToolProgress::Stage("after".into()));

        let reported: Vec<_> = seen.0.lock().unwrap().iter().filter(|seen| matches!(seen, ExecutionSeen::Reported(..))).cloned().collect();
        assert!(matches!(reported.as_slice(), [ExecutionSeen::Reported(_, ToolProgress::Stage(text))] if text == "before"), "{reported:?}");
        let ended = async {
            while !seen.under_way().is_empty() {
                tokio::task::yield_now().await;
            }
        };
        tokio::time::timeout(std::time::Duration::from_secs(5), ended).await.expect("the cancel ends what was under way");
        drop((execution, step));
    }
}
