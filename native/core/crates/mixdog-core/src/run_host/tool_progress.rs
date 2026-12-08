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

#[cfg(test)]
mod tests {
    use mixdog_protocol::ProcessHandle;
    use serde_json::json;

    use super::*;
    use mixdog_agent::env::Clock;
    use mixdog_core_run::run_host::progress::ProgressPublisher;

    struct At(i64);
    impl Clock for At {
        fn now_ms(&self) -> i64 {
            self.0
        }
    }

    fn run() -> (watch::Sender<RunProgress>, ProgressPublisher, Arc<RunToolProgress>) {
        let (tx, _rx) = watch::channel(RunProgress::default());
        let publisher = ProgressPublisher::new(tx.clone(), Arc::new(At(1_000)));
        let sink = RunToolProgress::new(tx.clone());
        (tx, publisher, sink)
    }

    fn hint(tx: &watch::Sender<RunProgress>) -> Option<Value> {
        tx.borrow().tool_hint().to_value()
    }

    #[test]
    fn a_running_tools_reports_form_its_hint_and_the_next_tool_call_clears_it() {
        let (tx, publisher, sink) = run();
        publisher.ask_start();
        publisher.tool_call(Some("shell"));
        assert_eq!(hint(&tx), None, "nothing reported yet");

        sink.progress(ToolProgress::ProcessStarted(ProcessHandle::from("p1")));
        sink.progress(ToolProgress::Stage("running 3s".into()));
        sink.progress(ToolProgress::Output(b"building\n".to_vec()));
        assert_eq!(hint(&tx), Some(json!({ "text": "running 3s", "processHandle": "p1", "outputTail": "building\n" })));

        // Output is the tool's current tail: a later one replaces it.
        sink.progress(ToolProgress::Output(b"done\n".to_vec()));
        assert_eq!(hint(&tx).unwrap()["outputTail"], "done\n");

        publisher.tool_call(Some("read"));
        assert_eq!(hint(&tx), None, "a new tool call invalidates the previous call's output");
    }

    /// A call started while its response streams reports before the loop marks the response's calls: a tool that reports
    /// its stage once is shown it once the turn runs its tools.
    #[test]
    fn what_a_call_reported_before_its_response_was_accepted_is_shown_while_it_runs() {
        let (tx, publisher, sink) = run();
        publisher.ask_start();
        publisher.stage("streaming");
        sink.execution_started(1, "c1");
        sink.execution_progress(1, ToolProgress::Stage("compiling".into()));
        assert_eq!(hint(&tx), None, "no tool runs yet");

        publisher.tool_call(Some("build"));
        publisher.tool_call(Some("read"));
        assert_eq!(hint(&tx), Some(json!({ "text": "compiling" })));
    }

    /// A call that finished no longer runs: what it reported is not shown beside a sibling that runs on silent, and a
    /// late write of it is not taken.
    #[test]
    fn a_finished_calls_report_is_gone_and_its_late_writes_are_ignored() {
        let (tx, publisher, sink) = run();
        publisher.ask_start();
        sink.execution_started(1, "c1");
        sink.execution_progress(1, ToolProgress::ProcessStarted(ProcessHandle::from("p1")));
        sink.execution_started(2, "c2");
        publisher.tool_call(Some("shell"));
        publisher.tool_call(Some("read"));
        assert_eq!(hint(&tx), Some(json!({ "processHandle": "p1" })));

        sink.execution_ended(1);
        assert_eq!(hint(&tx), None, "the shell finished and the read reported nothing");
        sink.execution_progress(1, ToolProgress::Output(b"late".to_vec()));
        assert_eq!(hint(&tx), None, "the finished call's late write is not taken");
    }

    #[test]
    fn the_tail_keeps_its_last_4000_characters_and_reads_lossily() {
        let (tx, publisher, sink) = run();
        publisher.ask_start();
        publisher.tool_call(Some("shell"));
        let long: String = (0..5000).map(|i| char::from(b'a' + (i % 26) as u8)).collect();
        sink.progress(ToolProgress::Output(long.clone().into_bytes()));
        let tail = hint(&tx).unwrap()["outputTail"].as_str().unwrap().to_owned();
        assert_eq!(tail.chars().count(), 4000);
        assert!(long.ends_with(&tail));

        sink.progress(ToolProgress::Output(vec![b'o', b'k', 0xff]));
        assert_eq!(hint(&tx).unwrap()["outputTail"], "ok\u{fffd}");
    }

    #[test]
    fn the_hint_shows_only_while_the_turn_runs_a_tool_and_late_writes_are_ignored() {
        let (tx, publisher, sink) = run();
        // No entry yet: a write creates none.
        sink.progress(ToolProgress::Output(b"early".to_vec()));
        assert_eq!(tx.borrow().stage(), None);

        publisher.ask_start();
        publisher.tool_call(Some("shell"));
        sink.progress(ToolProgress::Output(b"out".to_vec()));
        assert!(hint(&tx).is_some());
        publisher.stream_delta(mixdog_core_run::run_host::progress::StreamKind::Text);
        publisher.stage("streaming");
        assert_eq!(hint(&tx), None, "the tail is read in tool_running only");

        publisher.done(false);
        sink.progress(ToolProgress::Output(b"late".to_vec()));
        publisher.tool_call(Some("shell"));
        assert_eq!(hint(&tx), None, "a settled turn is never revived");
    }

    #[test]
    fn an_unchanged_report_wakes_nobody() {
        let (tx, publisher, sink) = run();
        publisher.ask_start();
        publisher.tool_call(Some("shell"));
        let mut changes = tx.subscribe();
        sink.progress(ToolProgress::Output(b"same".to_vec()));
        assert!(changes.has_changed().unwrap());
        changes.borrow_and_update();
        sink.progress(ToolProgress::Output(b"same".to_vec()));
        assert!(!changes.has_changed().unwrap());
    }

    /// Defect caught: streaming text/reasoning deltas waking `ToolHints` on every chunk or emitting
    /// redundant `Section::ProgressHint` publications when no tool hint changed.
    #[tokio::test]
    async fn pure_text_deltas_do_not_wake_or_notify_tool_hints() {
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicI64, Ordering};

        struct Moving(AtomicI64);
        impl Clock for Moving {
            fn now_ms(&self) -> i64 {
                self.0.load(Ordering::SeqCst)
            }
        }

        let (tx, rx) = watch::channel(RunProgress::default());
        let clock = Arc::new(Moving(AtomicI64::new(1_000)));
        let publisher = ProgressPublisher::new(tx.clone(), clock.clone());
        let sink = RunToolProgress::new(tx.clone());
        let published: Arc<Mutex<Vec<Option<Value>>>> = Arc::new(Mutex::new(Vec::new()));
        let notified = Arc::new(tokio::sync::Notify::new());
        let stop = CancellationToken::new();
        let driver = tokio::spawn({
            let published = published.clone();
            let notified = notified.clone();
            let done = stop.clone();
            async move {
                drive_hints(rx, done, move |section| {
                    let published = published.clone();
                    let notified = notified.clone();
                    async move {
                        if let Section::ProgressHint(value) = section {
                            published.lock().expect("published").push(value);
                            notified.notify_one();
                        }
                        true
                    }
                })
                .await;
            }
        });

        publisher.ask_start();
        publisher.stage("requesting");
        let mut probe = tx.subscribe();

        // First delta transitions requesting -> streaming (one stage wake, no hint published).
        clock.0.store(2_000, Ordering::SeqCst);
        stream_delta_quiet(&tx, clock.as_ref(), StreamKind::Text);
        assert!(probe.has_changed().unwrap(), "initial stage transition wakes stage followers");
        probe.borrow_and_update();

        // Subsequent text and reasoning deltas update timestamps in place without waking subscribers.
        for step in 1..=20 {
            clock.0.store(2_000 + step * 50, Ordering::SeqCst);
            stream_delta_quiet(&tx, clock.as_ref(), if step % 2 == 0 { StreamKind::Text } else { StreamKind::Reasoning });
            assert!(!probe.has_changed().unwrap(), "pure streaming delta {step} must not wake ToolHints");
        }
        let snap = tx.borrow().snapshot(3_000).expect("active snapshot");
        assert_eq!(snap.last_visible_text_at, 3_000, "timestamps still update in place");
        tokio::task::yield_now().await;
        assert!(published.lock().expect("published").is_empty(), "no ProgressHint emitted during text streaming");

        // Real tool progress still wakes and publishes its hint, and leaving tool_running clears it.
        publisher.tool_call(Some("shell"));
        sink.progress(ToolProgress::Stage("building".into()));
        notified.notified().await;
        assert_eq!(published.lock().expect("published").as_slice(), [Some(json!({ "text": "building" }))]);

        publisher.stage("streaming");
        notified.notified().await;
        assert_eq!(published.lock().expect("published").as_slice(), [Some(json!({ "text": "building" })), None]);

        stop.cancel();
        let _ = driver.await;
    }
}
