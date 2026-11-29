use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;

use mixdog_protocol::ThreadId;
use tokio::sync::Notify;

/// Whether the session already holds user input for a thread when a wait begins, so input that arrived before the
/// wait is not missed.
pub trait QueuedWake: Send + Sync {
    fn queued(&self, thread: &ThreadId) -> bool;
}

#[derive(Default)]
struct Waiter {
    woken: Mutex<bool>,
    notify: Notify,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Waiter {
    fn release(&self) -> bool {
        let mut woken = lock(&self.woken);
        if *woken {
            return false;
        }
        *woken = true;
        self.notify.notify_one();
        true
    }
}

/// The waits of the model's tools (`task wait`, a shell's hold), which only new user input ends: a task completion
/// never ends one, it reaches the model where the session delivers its queue.
#[derive(Default)]
pub struct WakeHub {
    waiters: Mutex<HashMap<ThreadId, Vec<Arc<Waiter>>>>,
    queued: Mutex<Vec<Arc<dyn QueuedWake>>>,
    /// The threads holding a user message of this turn that the session has not delivered yet.
    user_pending: Mutex<HashSet<ThreadId>>,
}

/// An active wait of one thread; dropping it ends the wait.
pub struct WaitGuard {
    hub: Arc<WakeHub>,
    thread: ThreadId,
    waiter: Arc<Waiter>,
}

impl WakeHub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Registers a source of already-queued wakes (the session's steering queue).
    pub fn register_queued(&self, source: Arc<dyn QueuedWake>) {
        lock(&self.queued).push(source);
    }

    /// Starts a wait for `thread`. User input already waiting for it releases the wait at once.
    pub fn begin(self: &Arc<Self>, thread: &ThreadId) -> WaitGuard {
        let waiter = Arc::new(Waiter::default());
        lock(&self.waiters).entry(thread.clone()).or_default().push(waiter.clone());
        // What the session reported while no wait was active: a wait registered after it must not miss it.
        if lock(&self.queued).iter().any(|source| source.queued(thread)) || self.user_pending(thread) {
            waiter.release();
        }
        WaitGuard { hub: self.clone(), thread: thread.clone(), waiter }
    }

    /// New user input for `thread`: every active wait of it ends; returns how many did.
    pub fn user_input(&self, thread: &ThreadId) -> usize {
        lock(&self.user_pending).insert(thread.clone());
        let waiters: Vec<Arc<Waiter>> = lock(&self.waiters).get(thread).cloned().unwrap_or_default();
        waiters.iter().filter(|w| w.release()).count()
    }

    /// Whether a user message of this turn is still undelivered: a wait may not start while one is.
    pub fn user_pending(&self, thread: &ThreadId) -> bool {
        lock(&self.user_pending).contains(thread)
    }

    /// What the session's queue holds for `thread` now: whether a user message in it is still undelivered.
    pub fn sync_pending(&self, thread: &ThreadId, user_pending: bool) {
        let mut pending = lock(&self.user_pending);
        if user_pending {
            pending.insert(thread.clone());
        } else {
            pending.remove(thread);
        }
    }

    /// A run of the thread starts or ends: nothing carries over between turns.
    pub fn reset(&self, thread: &ThreadId) {
        lock(&self.user_pending).remove(thread);
    }

    pub fn active_waits(&self, thread: &ThreadId) -> usize {
        lock(&self.waiters).get(thread).map_or(0, Vec::len)
    }
}

impl WaitGuard {
    /// Completes when the wait is released.
    pub async fn released(&self) {
        loop {
            if *lock(&self.waiter.woken) {
                return;
            }
            self.waiter.notify.notified().await;
        }
    }

    /// Whether new user input released the wait.
    pub fn woken(&self) -> bool {
        *lock(&self.waiter.woken)
    }
}

impl Drop for WaitGuard {
    fn drop(&mut self) {
        let mut waiters = lock(&self.hub.waiters);
        if let Some(list) = waiters.get_mut(&self.thread) {
            list.retain(|w| !Arc::ptr_eq(w, &self.waiter));
            if list.is_empty() {
                waiters.remove(&self.thread);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Queued;
    impl QueuedWake for Queued {
        fn queued(&self, _: &ThreadId) -> bool {
            true
        }
    }

    #[tokio::test]
    async fn user_input_releases_the_active_waits_of_its_thread() {
        let hub = WakeHub::new();
        let thread = ThreadId::from("t");
        let guard = hub.begin(&thread);
        assert_eq!(hub.active_waits(&thread), 1);
        assert_eq!(hub.user_input(&ThreadId::from("other")), 0);
        assert!(!guard.woken());
        assert_eq!(hub.user_input(&thread), 1);
        guard.released().await;
        assert!(guard.woken());
        drop(guard);
        assert_eq!(hub.active_waits(&thread), 0);
    }

    #[tokio::test]
    async fn input_queued_before_the_wait_releases_it_at_once() {
        let hub = WakeHub::new();
        hub.register_queued(Arc::new(Queued));
        let guard = hub.begin(&ThreadId::from("t"));
        guard.released().await;
        assert!(guard.woken());
    }

    /// Undelivered user input holds every wait released until the session reports it delivered; then nothing is left
    /// that releases or refuses a wait.
    #[test]
    fn pending_input_lasts_until_the_session_delivers_it() {
        let hub = WakeHub::new();
        let thread = ThreadId::from("t");
        hub.user_input(&thread);
        assert!(hub.user_pending(&thread));
        assert!(hub.begin(&thread).woken());
        hub.sync_pending(&thread, false);
        assert!(!hub.user_pending(&thread));
        assert!(!hub.begin(&thread).woken());
    }
}
