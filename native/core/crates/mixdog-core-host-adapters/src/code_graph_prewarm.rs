//! The code-graph prewarm timer (`session-runtime/prewarm/code-graph-prewarm.mjs`, with the
//! `warmup/timer-arm.mjs` discipline): one pending warm per cwd, upgraded by the first visible
//! provider token, parked while a turn or a session create is busy and woken when that settles, and
//! started for a cwd queued mid-flight when the running warm ends. The warm itself is
//! `CodeGraphTool::prewarm_if_project`; nothing here polls.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;

use async_trait::async_trait;
use tokio::task::JoinHandle;

/// What the timer reads of the runtime and the one thing it starts.
#[async_trait]
pub trait PrewarmWorld: Send + Sync {
    /// `codeGraphPrewarmEnabled` (`MIXDOG_DISABLE_CODE_GRAPH_PREWARM` unset).
    fn enabled(&self) -> bool;
    /// `codeGraphPrewarmDelayMs` (`MIXDOG_CODE_GRAPH_PREWARM_DELAY_MS`, 250 by default).
    fn delay(&self) -> Duration;
    fn close_requested(&self) -> bool;
    /// `busyReason()`: `turn-active` while a turn runs, `session-create` while one is being created.
    fn busy(&self) -> Option<&'static str>;
    /// `getCurrentCwd()`.
    fn current_cwd(&self) -> String;
    /// `prewarmCodeGraphIfProject(cwd)`; `Err` is a build that failed to start.
    async fn prewarm(&self, cwd: &str) -> Result<bool, String>;
    /// `bootProfile(event, detail)`.
    fn profile(&self, event: &str, detail: &str);
}

#[derive(Default)]
struct State {
    /// The cwd a warm is wanted for (`codeGraphPrewarmQueuedCwd`).
    queued_cwd: String,
    in_flight: bool,
    timer: Option<JoinHandle<()>>,
    /// The reason of a warm held until the runtime is idle (`parked`).
    parked: Option<&'static str>,
}

pub struct CodeGraphPrewarm {
    world: Arc<dyn PrewarmWorld>,
    state: Mutex<State>,
}

impl CodeGraphPrewarm {
    pub fn new(world: Arc<dyn PrewarmWorld>) -> Arc<Self> {
        Arc::new(Self { world, state: Mutex::default() })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `arm(key, delay, run)`: the timer unless one is pending or the runtime is closing.
    fn arm(self: &Arc<Self>, delay: Duration, reason: &'static str) {
        if self.world.close_requested() {
            return;
        }
        let mut state = self.state();
        if state.timer.as_ref().is_some_and(|timer| !timer.is_finished()) {
            return;
        }
        let this = Arc::clone(self);
        state.timer = Some(tokio::spawn(async move {
            mixdog_rt::time::sleep(delay).await;
            this.state().timer = None;
            if !this.world.close_requested() {
                this.on_timer(reason);
            }
        }));
    }

    /// `scheduleCodeGraphPrewarm(delayMs, reason)`.
    pub fn schedule(self: &Arc<Self>, delay: Option<Duration>, reason: &'static str) {
        if !self.world.enabled() {
            self.world.profile("code-graph:prewarm-skipped", "disabled");
            return;
        }
        if self.world.close_requested() {
            return;
        }
        let cwd = self.world.current_cwd();
        {
            let mut state = self.state();
            state.queued_cwd = cwd;
            if state.timer.as_ref().is_some_and(|timer| !timer.is_finished()) {
                // Upgrade a pending idle/cwd warm when the first visible provider token arrives: the
                // older timer would keep its non-overlap reason and defer the graph past the turn.
                if reason != "first-visible" {
                    return;
                }
                if let Some(timer) = state.timer.take() {
                    timer.abort();
                }
            }
        }
        self.arm(delay.unwrap_or_else(|| self.world.delay()), reason);
    }

    /// The busy state changed (a turn ended, a session create settled): a parked warm re-checks once.
    pub fn wake(self: &Arc<Self>) {
        let parked = self.state().parked.take();
        if let Some(reason) = parked {
            self.arm(Duration::ZERO, reason);
        }
    }

    fn on_timer(self: &Arc<Self>, reason: &'static str) {
        let busy = self.world.busy();
        // `first-visible` is armed after the first token: that warm may overlap the turn's remaining
        // generation instead of waiting until it ends.
        let overlaps = reason == "first-visible";
        if (busy == Some("turn-active") && !overlaps) || busy == Some("session-create") {
            self.world.profile("code-graph:prewarm-deferred", busy.unwrap_or_default());
            self.state().parked = Some(reason);
            return;
        }
        // The running warm's end starts the cwd queued meanwhile.
        if self.state().in_flight {
            self.world.profile("code-graph:prewarm-deferred", "in-flight");
            return;
        }
        self.run(reason);
    }

    fn run(self: &Arc<Self>, reason: &'static str) {
        let cwd = {
            let mut state = self.state();
            let queued = std::mem::take(&mut state.queued_cwd);
            state.in_flight = true;
            if queued.is_empty() { self.world.current_cwd() } else { queued }
        };
        self.world.profile("code-graph:prewarm:start", &format!("{cwd} ({reason})"));
        let this = Arc::clone(self);
        drop(tokio::spawn(async move {
            match this.world.prewarm(&cwd).await {
                Ok(true) => this.world.profile("code-graph:prewarm:scheduled", &cwd),
                Ok(false) => this.world.profile("code-graph:prewarm:no-project", &cwd),
                Err(error) => this.world.profile("code-graph:prewarm:failed", &format!("{cwd}: {error}")),
            }
            let queued = {
                let mut state = this.state();
                state.in_flight = false;
                !state.queued_cwd.is_empty()
            };
            if queued && !this.world.close_requested() {
                this.schedule(Some(Duration::ZERO), "queued");
            }
        }));
    }
}

/// `SessionDeps.code_graph_prewarm`: the sessions' events reach the one timer. `lazy` is
/// `codeGraphPrewarmLazy` (`runtime-tunables.mjs`).
pub struct SessionPrewarm {
    pub prewarm: Arc<CodeGraphPrewarm>,
    pub lazy: bool,
}

impl mixdog_core_session::session::prewarm_signals::CodeGraphPrewarmSignals for SessionPrewarm {
    fn schedule(&self, delay: Option<Duration>, reason: &'static str) {
        self.prewarm.schedule(delay, reason);
    }

    fn wake(&self) {
        self.prewarm.wake();
    }

    fn lazy(&self) -> bool {
        self.lazy
    }
}
