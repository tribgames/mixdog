//! The core ticker: one task on RT-C serves every deadline of the process.
//!
//! A deadline is an absolute [`Instant`] plus a callback; the ticker puts it on the tokio clock (its distance from now) so a
//! paused or advanced test clock moves it too, keeps them ordered, sleeps until the earliest, runs the due callbacks and sleeps
//! again; it never polls. Registering an earlier deadline than the current first wakes it to re-arm.
//!
//! Callbacks run inside a poll of the ticker task (RT-C, 5 ms bound): they must only flip a flag, send on a channel or `notify`,
//! never block, do I/O or take long. A panicking callback is contained and does not stop the ticker in a program that
//! unwinds (the relay); in `mixdogd` (`panic = "abort"`, or [`crate::abort_on_panic`] in a build that unwinds) it ends the
//! process. For "sleep until" inside async code use [`Ticker::wait_until`].

use std::collections::BTreeMap;
use std::future::Future;
use std::panic::AssertUnwindSafe;
use std::panic::catch_unwind;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::OnceLock;
use std::time::Instant;

use tokio::sync::Notify;
use tokio::sync::oneshot;

use crate::TaskClass;
use crate::scoped::on_tokio_clock;

type Callback = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct State {
    next_id: u64,
    /// Ordered by deadline (tokio clock), then registration order.
    pending: BTreeMap<(tokio::time::Instant, u64), Callback>,
}

struct Shared {
    state: Mutex<State>,
    /// Wakes the ticker task when the earliest deadline changes.
    changed: Notify,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

/// A deadline scheduler backed by a single task on RT-C.
#[derive(Clone)]
pub struct Ticker {
    shared: Arc<Shared>,
}

/// The process-wide ticker, started on first use. Requires an installed backend.
#[cfg(not(feature = "test-support"))]
pub fn ticker() -> &'static Ticker {
    static TICKER: OnceLock<Ticker> = OnceLock::new();
    TICKER.get_or_init(Ticker::start)
}

/// With `test-support` the ticker is per runtime: started inside the calling runtime, on its clock, and gone with it, so one test's
/// callbacks never run on another's clock. Outside a runtime, or in a process whose executors came from [`crate::exec::boot`], it
/// is the one process-wide ticker, as in production.
#[cfg(feature = "test-support")]
pub fn ticker() -> &'static Ticker {
    use std::collections::HashMap;

    static GLOBAL: OnceLock<Ticker> = OnceLock::new();
    static PER_RUNTIME: OnceLock<Mutex<HashMap<tokio::runtime::Id, &'static Ticker>>> = OnceLock::new();
    if !TEST_BACKEND.load(std::sync::atomic::Ordering::SeqCst) {
        return GLOBAL.get_or_init(Ticker::start);
    }
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return GLOBAL.get_or_init(Ticker::start);
    };
    let mut tickers = PER_RUNTIME.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner());
    tickers.entry(runtime.id()).or_insert_with(|| Box::leak(Box::new(Ticker::start())))
}

/// Set by [`crate::install`], which only a test calls itself: the backend is a test's, so [`ticker`] is per runtime.
#[cfg(feature = "test-support")]
pub(crate) static TEST_BACKEND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

async fn run(shared: Arc<Shared>) {
    loop {
        // Registered before the scan, so a deadline added meanwhile is not missed.
        let changed = shared.changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();

        let now = tokio::time::Instant::now();
        let (due, next) = {
            let mut state = shared.lock();
            let later = state.pending.split_off(&(now, u64::MAX));
            let due = std::mem::replace(&mut state.pending, later);
            (due, state.pending.keys().next().map(|(at, _)| *at))
        };
        for callback in due.into_values() {
            let _ = catch_unwind(AssertUnwindSafe(callback));
        }
        if let Some(at) = next {
            let _ = crate::time::timeout_at(at, changed).await;
        } else {
            changed.await;
        }
    }
}

/// Cancels one registered deadline. Dropping it does **not** cancel: the callback still fires.
#[must_use = "dropping the handle keeps the deadline armed; call cancel() to disarm it"]
pub struct TimerHandle {
    shared: Arc<Shared>,
    key: (tokio::time::Instant, u64),
    /// The deadline's place on a replay's clock, which fires it instead of the ticker task.
    #[cfg(feature = "virtual-clock")]
    queued: Option<crate::virtual_clock::Key>,
}
impl TimerHandle {
    /// Disarms the deadline. Returns `true` if it had not fired yet (its callback will never
    /// run), `false` if it already fired or was taken for firing.
    pub fn cancel(self) -> bool {
        #[cfg(feature = "virtual-clock")]
        if let Some(queued) = self.queued {
            crate::virtual_clock::disarm(queued);
        }
        self.shared.lock().pending.remove(&self.key).is_some()
    }
}
impl Ticker {
    /// Starts a ticker task on RT-C. Most code uses the process-wide [`ticker`]. Requires an
    /// installed backend.
    pub fn start() -> Self {
        let shared = Arc::new(Shared { state: Mutex::new(State::default()), changed: Notify::new() });
        // A replay's clock fires each deadline itself, in its own order (`register`).
        #[cfg(feature = "virtual-clock")]
        if crate::virtual_clock::active() {
            return Self { shared };
        }
        // Detached: the task lives as long as the runtime.
        drop(crate::spawn("core-ticker", TaskClass::Control, run(shared.clone())));
        Self { shared }
    }

    /// Runs `callback` once at `at` (immediately, on the next tick, if `at` has passed).
    pub fn register(&self, at: Instant, callback: impl FnOnce() + Send + 'static) -> TimerHandle {
        let key;
        let earliest;
        {
            let mut state = self.shared.lock();
            state.next_id += 1;
            key = (on_tokio_clock(at), state.next_id);
            state.pending.insert(key, Box::new(callback));
            earliest = state.pending.keys().next() == Some(&key);
        }
        if earliest {
            self.shared.changed.notify_waiters();
        }
        TimerHandle {
            shared: self.shared.clone(),
            key,
            #[cfg(feature = "virtual-clock")]
            queued: self.on_virtual_clock(at, key),
        }
    }

    /// Queues the deadline on a replay's clock, when one runs the process: at its due the clock runs the callback in a task on
    /// RT-C, unless a cancel took it first.
    #[cfg(feature = "virtual-clock")]
    fn on_virtual_clock(&self, at: Instant, key: (tokio::time::Instant, u64)) -> Option<crate::virtual_clock::Key> {
        if !crate::virtual_clock::active() {
            return None;
        }
        let shared = self.shared.clone();
        crate::virtual_clock::call_after(
            at.saturating_duration_since(Instant::now()),
            Box::new(move || {
                let callback = shared.lock().pending.remove(&key);
                if let Some(callback) = callback {
                    let _ = catch_unwind(AssertUnwindSafe(callback));
                }
            }),
        )
    }

    /// Resolves at `at`. Cancel-safe: dropping the future disarms the deadline.
    pub fn wait_until(&self, at: Instant) -> impl Future<Output = ()> + Send + use<> {
        let (tx, rx) = oneshot::channel();
        let handle = self.register(at, move || {
            let _ = tx.send(());
        });
        let guard = DisarmOnDrop(Some(handle));
        async move {
            let _guard = guard;
            let _ = rx.await;
        }
    }

    /// Deadlines currently armed.
    pub fn pending(&self) -> usize {
        self.shared.lock().pending.len()
    }
}
struct DisarmOnDrop(Option<TimerHandle>);
impl Drop for DisarmOnDrop {
    fn drop(&mut self) {
        if let Some(handle) = self.0.take() {
            let _ = handle.cancel();
        }
    }
}
