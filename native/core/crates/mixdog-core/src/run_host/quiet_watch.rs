//! Sample the response phase and, for attended turns, the quiet-time cue. Only transitions are published:
//! the client ticks the elapsed time from `since`. Neither signal drives the watchdog.

use std::sync::Arc;
use std::time::Duration;

use mixdog_agent::agent_tool::progress::Snapshot;
use mixdog_agent::env::{Clock, RetryWait};
use mixdog_core_agents::agents::quiet_progress::turn_quiet_state;
use mixdog_core_ports::ports::threads::Section;
use mixdog_core_run::run_host::progress::RunProgress;
use mixdog_core_session::session::RunPort;
use mixdog_rt::TaskClass;
use serde_json::{Map, Value, json};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_util::sync::{CancellationToken, DropGuard};

/// `QUIET_POLL_MS`.
const QUIET_POLL: Duration = Duration::from_secs(1);

/// `runtime.getTurnLiveness()` as the quiet state reads it. The snapshot keeps whether the sent request still waits for
/// its headers as a flag, so the record carries that flag in Node's own two stamps (a send at 1, no transport).
pub fn turn_liveness(snapshot: &Snapshot) -> Map<String, Value> {
    let mut row = json!({
        "stage": snapshot.stage,
        "lastProgressAt": snapshot.last_progress_at,
        "lastStreamDeltaAt": snapshot.last_stream_delta_at,
        "toolStartedAt": snapshot.tool_started_at,
        "askStartedAt": snapshot.ask_started_at,
        "currentTool": snapshot.current_tool,
    });
    if snapshot.awaiting_model_response {
        row["requestSentAt"] = json!(1);
        row["lastTransportAt"] = json!(0);
    }
    row.as_object().cloned().unwrap_or_default()
}

/// The task that publishes the turn's quiet state for the length of one run. Dropping it stops the task;
/// [`QuietWatch::finish`] also waits for it, so nothing is published after the run's outcome is on its way.
pub struct QuietWatch {
    stop: DropGuard,
    task: JoinHandle<()>,
}

impl QuietWatch {
    /// `warn_ms`: the lead's stall-watchdog warn point (`leadStallWarnMs`). `clock` and `waiter` are the run's: the poll
    /// is a wait of the injected waiter and every reading is at the injected clock's time.
    pub fn start(progress: watch::Receiver<RunProgress>, port: RunPort, clock: Arc<dyn Clock>, waiter: Arc<dyn RetryWait>, warn_ms: Option<f64>) -> Self {
        let stop = CancellationToken::new();
        let task = mixdog_rt::spawn("run-quiet-watch", TaskClass::Work, watch_quiet(clock, waiter, warn_ms, stop.clone(), progress, port));
        Self { stop: stop.drop_guard(), task }
    }

    pub async fn finish(self) {
        drop(self.stop);
        let _ = self.task.await;
    }
}

#[derive(Default)]
struct SpinnerSample {
    quiet: Option<Value>,
    response: Option<(&'static str, i64)>,
}

impl SpinnerSample {
    fn update(&mut self, run: &RunProgress, now: i64, warn_ms: Option<f64>) -> Option<Section> {
        let snapshot = run.snapshot(now);
        let quiet = warn_ms.and_then(|warn| turn_quiet_state(snapshot.as_ref().map(turn_liveness).as_ref(), now as f64, warn));
        let response = snapshot.and_then(|s| s.response_activity).map(|r| (r.phase, r.since));
        if response == self.response {
            if quiet == self.quiet {
                return None;
            }
            self.quiet = quiet.clone();
            return Some(Section::SpinnerQuiet(quiet));
        }
        self.response = response;
        let mut fields = Map::new();
        fields.insert("response".to_owned(), response.map_or(Value::Null, |(phase, since)| json!({ "phase": phase, "since": since })));
        if quiet != self.quiet {
            self.quiet = quiet.clone();
            fields.insert("quiet".to_owned(), quiet.unwrap_or(Value::Null));
        }
        Some(Section::Spinner(fields))
    }
}

async fn watch_quiet(
    clock: Arc<dyn Clock>,
    waiter: Arc<dyn RetryWait>,
    warn_ms: Option<f64>,
    done: CancellationToken,
    progress: watch::Receiver<RunProgress>,
    port: RunPort,
) {
    let mut shown = SpinnerSample::default();
    loop {
        tokio::select! {
            _ = done.cancelled() => return,
            _ = waiter.wait(QUIET_POLL) => {}
        }
        let Some(section) = shown.update(&progress.borrow(), clock.now_ms(), warn_ms) else { continue };
        tokio::select! {
            _ = done.cancelled() => return,
            sent = port.section(section) => {
                if sent.is_err() {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mixdog_core_run::run_host::progress::StreamKind;

    #[test]
    fn spinner_response_tracks_hidden_reasoning_without_republishing_each_chunk() {
        let mut run = RunProgress::default();
        let mut shown = SpinnerSample::default();
        let mut response = |run: &RunProgress, now| match shown.update(run, now, Some(0.0)) {
            Some(Section::Spinner(mut fields)) => fields.remove("response"),
            None => None,
            _ => panic!("expected only response phase changes"),
        };
        run.ask_start(1000);
        run.stage_change("requesting", 1100);
        run.submission_started(1, 1200);
        run.stream_delta(StreamKind::Keepalive, 1500);
        assert_eq!(response(&run, 1600), Some(json!({ "phase": "waiting", "since": 1200 })));
        run.stream_delta(StreamKind::Reasoning, 2000);
        assert_eq!(response(&run, 2000), Some(json!({ "phase": "thinking", "since": 2000 })));
        run.stream_delta(StreamKind::Reasoning, 3000);
        assert_eq!(response(&run, 3000), None);
        run.stream_delta(StreamKind::Keepalive, 47_000);
        assert_eq!(response(&run, 48_000), Some(json!({ "phase": "quiet", "since": 3000 })));
        run.tool_call(Some("read"), 49_000);
        assert_eq!(response(&run, 49_000), Some(Value::Null));
    }
}
