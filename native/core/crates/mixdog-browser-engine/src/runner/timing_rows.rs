use std::future::Future;
use std::sync::Mutex;

use mixdog_app_protocol_host::v2::browser_engine::BrowserInputTiming;
use mixdog_browser_policy::timing::Collector;
use mixdog_browser_policy::timing::CommandTiming;
use mixdog_browser_policy::timing::HostPhaseTimes;
use mixdog_browser_policy::timing::Phase;
use mixdog_rt::time::Instant;

/// Runs `operation` inside `phase` of the command's timing row when the command keeps one.
pub async fn timed<T>(timer: Option<&CommandTimer>, phase: Phase, operation: impl Future<Output = T>) -> T {
    match timer {
        Some(timer) => timer.phase(phase, operation).await,
        None => operation.await,
    }
}

/// The clock and the record of one running command.
pub struct CommandTimer {
    origin: Instant,
    collector: Mutex<Option<Collector>>,
}

impl CommandTimer {
    /// A command that waited `queue_ms` in the queue and starts now.
    pub fn start(queue_ms: f64) -> Self {
        Self { origin: Instant::now(), collector: Mutex::new(Some(Collector::start(queue_ms, 0.0))) }
    }

    fn now_ms(&self) -> f64 {
        self.origin.elapsed().as_secs_f64() * 1000.0
    }

    fn with<R>(&self, edit: impl FnOnce(&mut Collector, f64) -> R) -> Option<R> {
        let now = self.now_ms();
        let mut held = self.collector.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        held.as_mut().map(|collector| edit(collector, now))
    }

    /// Runs `operation` inside `phase` (`measureBrowserPhase`): a phase inside the same phase counts once.
    pub async fn phase<T>(&self, phase: Phase, operation: impl Future<Output = T>) -> T {
        self.with(|collector, now| collector.enter(phase, now));
        let out = operation.await;
        self.with(|collector, now| collector.exit(phase, now));
        out
    }

    /// Runs `operation` as step `index` of a sequence (`measureBrowserStep`): the phase deltas belong to exactly that step.
    pub async fn step<T>(&self, index: u32, operation: impl Future<Output = T>) -> T {
        let mark = self.with(|collector, now| collector.step_begin(now));
        let out = operation.await;
        if let Some(mark) = mark {
            self.with(|collector, now| collector.step_end(&mark, index, now));
        }
        out
    }

    /// What the host counted of the input it dispatched: its time is the command's input phase.
    pub fn merge_input(&self, timings: &[BrowserInputTiming]) {
        if timings.is_empty() {
            return;
        }
        let host = HostPhaseTimes { input_ms: timings.iter().map(|timing| timing.input_ms).sum(), ..HostPhaseTimes::default() };
        self.with(|collector, _| collector.merge_host(&host));
    }

    /// The command ended, returned or failed: the record, closed to every later call. A second call answers the same record empty-handed.
    pub fn finish(&self) -> CommandTiming {
        let now = self.now_ms();
        let taken = self.collector.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).take();
        taken.map(|collector| collector.finish(now)).unwrap_or_default()
    }
}
