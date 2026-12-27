use std::sync::Arc;

use mixdog_core_api::domain::tool::ProgressSink;
use mixdog_core_api::domain::tool::ToolProgress;
use mixdog_rt::TaskClass;
use serde_json::Value;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tokio_util::sync::DropGuard;

use mixdog_agent::env::Clock;
use mixdog_core_ports::ports::threads::Section;
use mixdog_core_run::run_host::progress::RunProgress;
use mixdog_core_run::run_host::progress::StreamKind;
use mixdog_core_session::session::RunPort;

/// Records a stream delta on `progress` in place without waking watch subscribers (`ToolHints`,
/// `TurnLiveness`) unless the visible stage changed (e.g., `requesting` -> `streaming`). Readers
/// that poll timestamps (`Watchdog`, `QuietWatch`, status reads) borrow the updated stamps directly.
pub(crate) fn stream_delta_quiet(progress: &watch::Sender<RunProgress>, clock: &dyn Clock, kind: StreamKind) {
    let now = clock.now_ms();
    progress.send_if_modified(|run| {
        let before = run.stage();
        run.stream_delta(kind, now);
        run.stage() != before
    });
}

/// The run's progress sink over the session cell's progress value.
pub struct RunToolProgress {
    progress: watch::Sender<RunProgress>,
}

impl RunToolProgress {
    pub fn new(progress: watch::Sender<RunProgress>) -> Arc<Self> {
        Arc::new(Self { progress })
    }
}

impl ProgressSink for RunToolProgress {
    fn progress(&self, progress: ToolProgress) {
        self.progress.send_if_modified(|run| run.tool_progress(None, progress));
    }

    fn execution_started(&self, execution: u64, _: &str) {
        self.progress.send_if_modified(|run| {
            run.execution_started(execution);
            false
        });
    }

    fn execution_progress(&self, execution: u64, progress: ToolProgress) {
        self.progress.send_if_modified(|run| run.tool_progress(Some(execution), progress));
    }

    fn execution_ended(&self, execution: u64) {
        self.progress.send_if_modified(|run| run.execution_ended(execution));
    }
}

/// The task that publishes the running tool's hint for the length of one run. Dropping it stops
/// the task; [`ToolHints::finish`] also waits for it, so nothing is published after the run's
/// outcome is on its way.
pub struct ToolHints {
    stop: DropGuard,
    task: JoinHandle<()>,
}

impl ToolHints {
    pub fn start(changes: watch::Receiver<RunProgress>, port: RunPort) -> Self {
        let stop = CancellationToken::new();
        let done = stop.clone();
        let task = mixdog_rt::spawn("run-tool-hint", TaskClass::Work, async move {
            drive_hints(changes, done, move |section| {
                let port = port.clone();
                async move { port.section(section).await.is_ok() }
            })
            .await;
        });
        Self { stop: stop.drop_guard(), task }
    }

    pub async fn finish(self) {
        drop(self.stop);
        let _ = self.task.await;
    }
}

async fn drive_hints<P, F>(mut changes: watch::Receiver<RunProgress>, done: CancellationToken, publish: P)
where
    P: Fn(Section) -> F,
    F: std::future::Future<Output = bool>,
{
    let mut shown: Option<Value> = None;
    loop {
        tokio::select! {
            _ = done.cancelled() => return,
            changed = changes.changed() => {
                if changed.is_err() {
                    return;
                }
            }
        }
        let hint = changes.borrow_and_update().tool_hint().to_value();
        if hint == shown {
            continue;
        }
        let section = Section::ProgressHint(hint.clone());
        tokio::select! {
            _ = done.cancelled() => return,
            ok = publish(section) => {
                if !ok {
                    return;
                }
            }
        }
        shown = hint;
    }
}
