use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;

use mixdog_protocol::ThreadId;
use tokio::sync::Notify;

/// Why a passive wait (a shell's foreground hold) was released early.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WakeReason {
    /// New user input or steering queued for the thread; outranks a notification.
    UserInput,
    /// A deliverable task completion notification queued for the thread, with the notified task id when known.
    Notification(Option<String>),
}

/// Whether the session already holds deliverable input for a thread when a wait begins, so input that arrived before
/// the wait is not missed.
pub trait QueuedWake: Send + Sync {
    /// Returns (and for a one-shot notification wake, consumes) a deliverable wake already queued for `thread` when a
    /// wait begins. `waited_task_id` is the task being waited on (when known), so a notification for that task itself
    /// is neither returned nor consumed.
    fn take_queued(&self, thread: &ThreadId, waited_task_id: Option<&str>) -> Option<WakeReason>;

    /// Returns (and for a one-shot notification wake, consumes) a deliverable notification wake already queued for
    /// `thread` when a wait that ignores `UserInput` begins.
    fn take_queued_notification(&self, thread: &ThreadId, waited_task_id: Option<&str>) -> Option<Option<String>> {
        match self.take_queued(thread, waited_task_id) {
            Some(WakeReason::Notification(id)) => Some(id),
            _ => None,
        }
    }

    /// Whether `thread` currently holds an unconsumed deliverable notification wake (read-only).
    fn has_notification(&self, _thread: &ThreadId) -> bool {
        false
    }

    /// Marks any pending notification wake for `task_id` on `thread` as consumed (for example after `task read`
    /// acknowledged its completion).
    fn acknowledge(&self, _thread: &ThreadId, _task_id: &str) {}

    /// Whether `thread`'s queue still holds the notification of `execution_id`, not yet taken by a turn; `None` when this
    /// source cannot tell (the thread is not loaded here).
    fn queued(&self, _thread: &ThreadId, _execution_id: &str) -> Option<bool> {
        None
    }

    /// Whether `thread` is a delegated agent's that runs no turn now; `false` when this source cannot tell.
    fn agent_left(&self, _thread: &ThreadId) -> bool {
        false
    }
}

struct Waiter {
    /// Task id this waiter is waiting on; a notification for this same task does not release the wait as a "still running"
    /// notification wake, since its own settled signal delivers the completion.
    waited_task_id: Option<String>,
    wake_on_user_input: bool,
    /// A watch for user input alone ([`WakeHub::watch_user_input`]) ignores notification wakes.
    wake_on_notification: bool,
    reason: Mutex<Option<WakeReason>>,
    notify: Notify,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn clean_task_id(task_id: Option<&str>) -> Option<String> {
    task_id.map(str::trim).filter(|id| !id.is_empty()).map(str::to_owned)
}

impl Waiter {
    fn new(waited_task_id: Option<String>, wake_on_user_input: bool) -> Self {
        Self { waited_task_id, wake_on_user_input, wake_on_notification: true, reason: Mutex::new(None), notify: Notify::new() }
    }

    fn release(&self, wake: WakeReason) -> bool {
        match wake {
            WakeReason::UserInput if !self.wake_on_user_input => return false,
            WakeReason::Notification(_) if !self.wake_on_notification => return false,
            _ => {}
        }
        let mut reason = lock(&self.reason);
        match (&*reason, &wake) {
            (None, _) => {
                *reason = Some(wake);
                self.notify.notify_one();
                true
            }
            (Some(WakeReason::Notification(_)), WakeReason::UserInput) => {
                *reason = Some(WakeReason::UserInput);
                self.notify.notify_one();
                true
            }
            _ => false,
        }
    }
}

#[derive(Default)]
struct WakeState {
    waiters: HashMap<ThreadId, Vec<Arc<Waiter>>>,
    /// The threads holding a user message of this turn that the session has not delivered yet.
    user_pending: HashSet<ThreadId>,
    /// How many prompts each thread's user has sent: a change tells that the user sent a new turn.
    user_prompts: HashMap<ThreadId, u64>,
}

/// The passive waits of the model's tools (a shell's foreground hold), which new user input or a deliverable task
/// notification ends so the turn can receive it at its next boundary.
#[derive(Default)]
pub struct WakeHub {
    state: Mutex<WakeState>,
    queued: Mutex<Vec<Arc<dyn QueuedWake>>>,
    /// Counts every user prompt of every thread, so a watcher of the counts learns of one as it is sent.
    prompted: tokio::sync::watch::Sender<u64>,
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

    /// Starts a wait for `thread`. Deliverable input or a pending notification already waiting for it releases the wait at once.
    pub fn begin(self: &Arc<Self>, thread: &ThreadId) -> WaitGuard {
        self.begin_for_task(thread, None)
    }

    /// Starts a wait for `thread` on `task_id` (when waiting on a specific task). User input outranks a notification,
    /// and a pending notification for `task_id` itself does not release this wait.
    pub fn begin_for_task(self: &Arc<Self>, thread: &ThreadId, task_id: Option<&str>) -> WaitGuard {
        self.begin_with_options(thread, task_id, true)
    }

    /// Starts a wait for `thread` on `task_id` with explicit control over whether queued `UserInput` wakes release it.
    /// When `wake_on_user_input` is `false`, pending user input does not release the wait, while deliverable background
    /// task notifications still do.
    pub fn begin_with_options(self: &Arc<Self>, thread: &ThreadId, task_id: Option<&str>, wake_on_user_input: bool) -> WaitGuard {
        let waited = clean_task_id(task_id);
        let waiter = Arc::new(Waiter::new(waited.clone(), wake_on_user_input));

        let user_pending = {
            let mut state = lock(&self.state);
            state.waiters.entry(thread.clone()).or_default().push(waiter.clone());
            state.user_pending.contains(thread)
        };

        if wake_on_user_input && user_pending {
            waiter.release(WakeReason::UserInput);
        } else if lock(&waiter.reason).is_none() {
            let sources: Vec<Arc<dyn QueuedWake>> = lock(&self.queued).clone();
            for source in sources {
                if wake_on_user_input {
                    if matches!(lock(&waiter.reason).as_ref(), Some(WakeReason::UserInput)) {
                        break;
                    }
                    let Some(reason) = source.take_queued(thread, waited.as_deref()) else { continue };
                    match reason {
                        WakeReason::UserInput => {
                            let waiters: Vec<Arc<Waiter>> = lock(&self.state).waiters.get(thread).cloned().unwrap_or_default();
                            for active in &waiters {
                                active.release(WakeReason::UserInput);
                            }
                            break;
                        }
                        WakeReason::Notification(id) => {
                            let id = clean_task_id(id.as_deref());
                            if waited.is_none() || id != waited {
                                self.notification(thread, id.as_deref());
                            }
                        }
                    }
                } else {
                    if lock(&waiter.reason).is_some() {
                        break;
                    }
                    let Some(id) = source.take_queued_notification(thread, waited.as_deref()) else { continue };
                    let id = clean_task_id(id.as_deref());
                    if waited.is_none() || id != waited {
                        self.notification(thread, id.as_deref());
                    }
                }
            }
        }
        WaitGuard { hub: self.clone(), thread: thread.clone(), waiter }
    }

    /// Watches `thread` for new user input only, without taking part in the wake hand-off: notification wakes never
    /// release it, and it neither takes a queued wake nor releases another wait. Undelivered user input releases it at once.
    pub fn watch_user_input(self: &Arc<Self>, thread: &ThreadId) -> WaitGuard {
        let waiter = Arc::new(Waiter { wake_on_notification: false, ..Waiter::new(None, true) });
        let user_pending = {
            let mut state = lock(&self.state);
            state.waiters.entry(thread.clone()).or_default().push(waiter.clone());
            state.user_pending.contains(thread)
        };
        if user_pending {
            waiter.release(WakeReason::UserInput);
        }
        WaitGuard { hub: self.clone(), thread: thread.clone(), waiter }
    }

    /// New user input for `thread`: every active wait of it ends; returns how many did.
    pub fn user_input(&self, thread: &ThreadId) -> usize {
        let mut state = lock(&self.state);
        state.user_pending.insert(thread.clone());
        let waiters: Vec<Arc<Waiter>> = state.waiters.get(thread).cloned().unwrap_or_default();
        waiters.iter().filter(|w| w.release(WakeReason::UserInput)).count()
    }

    /// Signals active waits of `thread` (except one waiting on `task_id` itself) that a deliverable task completion
    /// notification arrived. Holds no queue state of its own; pre-wait notifications are owned by registered
    /// [`QueuedWake`] sources.
    pub fn notification(&self, thread: &ThreadId, task_id: Option<&str>) -> usize {
        let id = clean_task_id(task_id);
        let waiters: Vec<Arc<Waiter>> = lock(&self.state).waiters.get(thread).cloned().unwrap_or_default();
        let mut released = 0usize;
        for waiter in &waiters {
            if id.is_some() && waiter.waited_task_id == id {
                continue;
            }
            if waiter.release(WakeReason::Notification(id.clone())) {
                released += 1;
            }
        }
        released
    }

    /// Tells registered [`QueuedWake`] sources that `task_id` was acknowledged (e.g. via `task read`).
    pub fn clear_notification(&self, thread: &ThreadId, task_id: &str) {
        let Some(id) = clean_task_id(Some(task_id)) else {
            return;
        };
        let sources: Vec<Arc<dyn QueuedWake>> = lock(&self.queued).clone();
        for source in sources {
            source.acknowledge(thread, &id);
        }
    }

    /// Whether a user message of this turn is still undelivered: a wait may not start while one is.
    pub fn user_pending(&self, thread: &ThreadId) -> bool {
        lock(&self.state).user_pending.contains(thread)
    }

    /// Whether any registered [`QueuedWake`] source holds an unconsumed deliverable notification wake for `thread`.
    pub fn notification_pending(&self, thread: &ThreadId) -> bool {
        let sources: Vec<Arc<dyn QueuedWake>> = lock(&self.queued).clone();
        sources.iter().any(|s| s.has_notification(thread))
    }

    /// Whether `thread`'s queue still holds the notification of `execution_id`, not yet taken by a turn: `Some(true)` when a
    /// source holds it, `Some(false)` when a source can tell it does not, `None` when no source can tell.
    pub fn notification_queued(&self, thread: &ThreadId, execution_id: &str) -> Option<bool> {
        let sources: Vec<Arc<dyn QueuedWake>> = lock(&self.queued).clone();
        let mut known = None;
        for source in sources {
            match source.queued(thread, execution_id) {
                Some(true) => return Some(true),
                Some(false) => known = Some(false),
                None => {}
            }
        }
        known
    }

    /// Whether `thread` is a delegated agent's that has ended its turn, so nobody looks at what it left running.
    pub fn agent_left(&self, thread: &ThreadId) -> bool {
        let sources: Vec<Arc<dyn QueuedWake>> = lock(&self.queued).clone();
        sources.iter().any(|source| source.agent_left(thread))
    }

    /// `thread`'s user sent a prompt.
    pub fn user_prompt(&self, thread: &ThreadId) {
        *lock(&self.state).user_prompts.entry(thread.clone()).or_default() += 1;
        self.prompted.send_modify(|count| *count = count.wrapping_add(1));
    }

    /// How many prompts `thread`'s user has sent since this hub began.
    pub fn user_prompts(&self, thread: &ThreadId) -> u64 {
        lock(&self.state).user_prompts.get(thread).copied().unwrap_or_default()
    }

    /// Changes with every user prompt of any thread.
    pub fn prompt_updates(&self) -> tokio::sync::watch::Receiver<u64> {
        self.prompted.subscribe()
    }

    /// What the session's queue holds for `thread` now: whether a user message in it is still undelivered.
    pub fn sync_pending(&self, thread: &ThreadId, user_pending: bool) {
        let mut state = lock(&self.state);
        if user_pending {
            state.user_pending.insert(thread.clone());
            let waiters: Vec<Arc<Waiter>> = state.waiters.get(thread).cloned().unwrap_or_default();
            for waiter in &waiters {
                waiter.release(WakeReason::UserInput);
            }
        } else {
            state.user_pending.remove(thread);
        }
    }

    /// A run of the thread starts or ends: nothing carries over between turns.
    pub fn reset(&self, thread: &ThreadId) {
        lock(&self.state).user_pending.remove(thread);
    }

    pub fn active_waits(&self, thread: &ThreadId) -> usize {
        lock(&self.state).waiters.get(thread).map_or(0, Vec::len)
    }
}

impl WaitGuard {
    /// Completes when the wait is released and returns why.
    pub async fn released(&self) -> WakeReason {
        loop {
            if let Some(reason) = lock(&self.waiter.reason).clone() {
                return reason;
            }
            self.waiter.notify.notified().await;
        }
    }

    /// Whether user input or a notification released the wait.
    pub fn woken(&self) -> bool {
        lock(&self.waiter.reason).is_some()
    }

    /// Why the wait was released, if it was.
    pub fn reason(&self) -> Option<WakeReason> {
        lock(&self.waiter.reason).clone()
    }
}

impl Drop for WaitGuard {
    fn drop(&mut self) {
        let mut state = lock(&self.hub.state);
        if let Some(list) = state.waiters.get_mut(&self.thread) {
            list.retain(|w| !Arc::ptr_eq(w, &self.waiter));
            if list.is_empty() {
                state.waiters.remove(&self.thread);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FixedQueued(Option<WakeReason>);
    impl QueuedWake for FixedQueued {
        fn take_queued(&self, _: &ThreadId, _: Option<&str>) -> Option<WakeReason> {
            self.0.clone()
        }
    }

    struct OneShotQueued(Mutex<Option<Option<String>>>);
    impl OneShotQueued {
        fn new(task_id: Option<&str>) -> Arc<Self> {
            Arc::new(Self(Mutex::new(Some(clean_task_id(task_id)))))
        }
        fn clear(&self) {
            *lock(&self.0) = None;
        }
    }
    impl QueuedWake for OneShotQueued {
        fn take_queued(&self, _: &ThreadId, waited_task_id: Option<&str>) -> Option<WakeReason> {
            let waited = clean_task_id(waited_task_id);
            let mut slot = lock(&self.0);
            let id = slot.as_ref()?;
            if waited.is_some() && *id == waited {
                return None;
            }
            let id = slot.take().flatten();
            Some(WakeReason::Notification(id))
        }
        fn has_notification(&self, _: &ThreadId) -> bool {
            lock(&self.0).is_some()
        }
        fn acknowledge(&self, _: &ThreadId, task_id: &str) {
            let mut slot = lock(&self.0);
            if slot.as_ref().is_some_and(|id| id.as_deref() == Some(task_id)) {
                *slot = None;
            }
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
        assert_eq!(guard.released().await, WakeReason::UserInput);
        assert!(guard.woken());
        assert_eq!(guard.reason(), Some(WakeReason::UserInput));
        drop(guard);
        assert_eq!(hub.active_waits(&thread), 0);
    }

    #[tokio::test]
    async fn input_queued_before_the_wait_releases_it_at_once() {
        let hub = WakeHub::new();
        hub.register_queued(Arc::new(FixedQueued(Some(WakeReason::UserInput))));
        let guard = hub.begin(&ThreadId::from("t"));
        assert_eq!(guard.released().await, WakeReason::UserInput);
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
        assert_eq!(hub.begin(&thread).reason(), Some(WakeReason::UserInput));
        hub.sync_pending(&thread, false);
        assert!(!hub.user_pending(&thread));
        assert!(!hub.begin(&thread).woken());
    }

    #[tokio::test]
    async fn notification_releases_active_waits_with_task_id_and_does_not_repeat() {
        let hub = WakeHub::new();
        let thread = ThreadId::from("t");
        let other = ThreadId::from("other");
        let g1 = hub.begin(&thread);
        let g2 = hub.begin_for_task(&thread, Some("waited-1"));
        let g_other = hub.begin(&other);

        assert_eq!(hub.notification(&thread, Some("agent-9")), 2);
        assert_eq!(g1.released().await, WakeReason::Notification(Some("agent-9".into())));
        assert_eq!(g2.released().await, WakeReason::Notification(Some("agent-9".into())));
        assert!(!g_other.woken());
        assert!(!hub.notification_pending(&thread));

        // WakeHub holds no queue copy: a later wait does not wake again.
        let next = hub.begin(&thread);
        assert!(!next.woken());
    }

    #[tokio::test]
    async fn notification_queued_before_wait_releases_once_at_entry_and_never_repeats() {
        let hub = WakeHub::new();
        let thread = ThreadId::from("t");
        let source = OneShotQueued::new(Some("job-2"));
        hub.register_queued(source);
        assert!(hub.notification_pending(&thread));

        let first = hub.begin(&thread);
        assert_eq!(first.released().await, WakeReason::Notification(Some("job-2".into())));
        assert!(!hub.notification_pending(&thread));

        // Once consumed, a subsequent wait is not released again.
        let second = hub.begin(&thread);
        assert!(!second.woken());
    }

    #[test]
    fn user_input_outranks_a_notification_at_wait_entry() {
        let hub = WakeHub::new();
        let thread = ThreadId::from("t");
        let source = OneShotQueued::new(Some("job-3"));
        hub.register_queued(source.clone());
        hub.user_input(&thread);
        let g = hub.begin(&thread);
        assert_eq!(g.reason(), Some(WakeReason::UserInput));
        // User input won without consuming the queued notification.
        assert!(source.has_notification(&thread));

        // Same precedence across registered QueuedWake sources regardless of registration order.
        let hub2 = WakeHub::new();
        hub2.register_queued(Arc::new(FixedQueued(Some(WakeReason::Notification(Some("job-3".into()))))));
        hub2.register_queued(Arc::new(FixedQueued(Some(WakeReason::UserInput))));
        assert_eq!(hub2.begin(&thread).reason(), Some(WakeReason::UserInput));
    }

    /// User input arriving after a notification released an active wait (before the tool reads
    /// the wake reason) upgrades the waiter's reason to `UserInput`, and a later notification never downgrades it.
    #[tokio::test]
    async fn user_input_upgrades_an_active_wait_already_released_by_notification() {
        let hub = WakeHub::new();
        let thread = ThreadId::from("t");
        let guard = hub.begin_for_task(&thread, Some("waited-1"));

        assert_eq!(hub.notification(&thread, Some("peer-1")), 1);
        assert_eq!(guard.reason(), Some(WakeReason::Notification(Some("peer-1".into()))));

        assert_eq!(hub.user_input(&thread), 1);
        assert_eq!(guard.reason(), Some(WakeReason::UserInput));
        assert_eq!(guard.released().await, WakeReason::UserInput);

        // A later notification never downgrades UserInput.
        assert_eq!(hub.notification(&thread, Some("peer-2")), 0);
        assert_eq!(guard.reason(), Some(WakeReason::UserInput));
    }

    #[test]
    fn notification_for_the_waited_task_itself_does_not_release_its_wait() {
        let hub = WakeHub::new();
        let thread = ThreadId::from("t");
        let self_wait = hub.begin_for_task(&thread, Some("task-1"));
        let other_wait = hub.begin_for_task(&thread, Some("task-2"));
        assert_eq!(hub.notification(&thread, Some("task-1")), 1);
        assert!(!self_wait.woken());
        assert_eq!(other_wait.reason(), Some(WakeReason::Notification(Some("task-1".into()))));

        // While self_wait is still active, another notification for task-1 does not release it.
        assert_eq!(hub.notification(&thread, Some("task-1")), 0);
        assert!(!self_wait.woken());
        drop(self_wait);
        drop(other_wait);

        // Pre-queued notification from the session source for task-1 does not release a wait on task-1 itself,
        // and clear_notification acknowledges it so a later wait on another task does not wake.
        let source = OneShotQueued::new(Some("task-1"));
        hub.register_queued(source);
        assert!(hub.notification_pending(&thread));
        assert!(!hub.begin_for_task(&thread, Some("task-1")).woken());
        hub.clear_notification(&thread, "task-1");
        assert!(!hub.notification_pending(&thread));
        assert!(!hub.begin_for_task(&thread, Some("task-2")).woken());
    }

    #[test]
    fn delivered_or_reset_notification_clears_pending_wake() {
        let hub = WakeHub::new();
        let thread = ThreadId::from("t");
        let source = OneShotQueued::new(Some("job-4"));
        hub.register_queued(source.clone());
        assert!(hub.notification_pending(&thread));
        source.clear();
        assert!(!hub.notification_pending(&thread));
        assert!(!hub.begin(&thread).woken());

        hub.user_input(&thread);
        hub.reset(&thread);
        assert!(!hub.user_pending(&thread));
        assert!(!hub.begin(&thread).woken());
    }

    #[tokio::test]
    async fn sibling_claiming_notification_at_entry_also_releases_already_waiting_siblings() {
        let hub = WakeHub::new();
        let thread = ThreadId::from("t");
        let wait_a = hub.begin_for_task(&thread, Some("task-a"));
        let wait_self = hub.begin_for_task(&thread, Some("job-peer"));

        let source = OneShotQueued::new(Some("job-peer"));
        hub.register_queued(source);
        assert!(hub.notification_pending(&thread));

        // Sibling B enters while A is already waiting and consumes the queued notification at entry:
        // both B and already-waiting A must wake, while the waiter on `job-peer` itself keeps waiting.
        let wait_b = hub.begin_for_task(&thread, Some("task-b"));
        assert_eq!(wait_b.released().await, WakeReason::Notification(Some("job-peer".into())));
        assert_eq!(wait_a.released().await, WakeReason::Notification(Some("job-peer".into())));
        assert!(!wait_self.woken());
        assert!(!hub.notification_pending(&thread));

        drop(wait_a);
        drop(wait_b);
        drop(wait_self);
        assert!(!hub.begin(&thread).woken(), "consumed notification must not repeat for a later wait");
    }

    /// The hub counts each thread's user prompts apart and tells a watcher of each; it asks its sources whether a notification
    /// is still queued, and a source that cannot tell (a thread not loaded) leaves the answer unknown.
    #[test]
    fn user_prompts_are_counted_per_thread_and_a_queued_notification_is_asked_of_the_sources() {
        struct Holds(&'static str);
        impl QueuedWake for Holds {
            fn take_queued(&self, _: &ThreadId, _: Option<&str>) -> Option<WakeReason> {
                None
            }
            fn queued(&self, thread: &ThreadId, execution_id: &str) -> Option<bool> {
                (thread.as_str() == "t").then_some(execution_id == self.0)
            }
        }
        let hub = WakeHub::new();
        let (t, other) = (ThreadId::from("t"), ThreadId::from("other"));
        let mut prompted = hub.prompt_updates();
        assert_eq!(hub.user_prompts(&t), 0);
        hub.user_prompt(&t);
        assert!(prompted.has_changed().unwrap(), "a watcher learns of the prompt");
        prompted.borrow_and_update();
        hub.user_prompt(&t);
        assert_eq!((hub.user_prompts(&t), hub.user_prompts(&other)), (2, 0));
        assert!(prompted.has_changed().unwrap());
        assert_eq!(hub.notification_queued(&t, "job-1:check-in:5"), None, "no source can tell");
        hub.register_queued(Arc::new(Holds("job-1:check-in:5")));
        assert_eq!(hub.notification_queued(&t, "job-1:check-in:5"), Some(true));
        assert_eq!(hub.notification_queued(&t, "job-1:check-in:9"), Some(false));
        assert_eq!(hub.notification_queued(&other, "job-1:check-in:5"), None, "a thread the source does not hold");
    }

    #[tokio::test]
    async fn sync_pending_true_releases_active_waiters() {
        let hub = WakeHub::new();
        let thread = ThreadId::from("t");
        let wait = hub.begin(&thread);
        assert!(!wait.woken());
        hub.sync_pending(&thread, true);
        assert!(hub.user_pending(&thread));
        assert_eq!(wait.released().await, WakeReason::UserInput);
    }

    #[tokio::test]
    async fn wait_ignoring_user_input_stays_asleep_on_user_input_but_wakes_on_notifications() {
        struct BothQueued {
            notif: Mutex<Option<Option<String>>>,
        }
        impl QueuedWake for BothQueued {
            fn take_queued(&self, _thread: &ThreadId, _waited_task_id: Option<&str>) -> Option<WakeReason> {
                Some(WakeReason::UserInput)
            }
            fn take_queued_notification(&self, _thread: &ThreadId, _waited_task_id: Option<&str>) -> Option<Option<String>> {
                self.notif.lock().unwrap().take()
            }
        }

        let hub = WakeHub::new();
        let thread = ThreadId::from("t");
        hub.user_input(&thread);
        assert!(hub.user_pending(&thread));

        // Pre-existing user_pending + subsequent user_input/sync_pending do not wake an ignoring waiter.
        let wait = hub.begin_with_options(&thread, None, false);
        assert!(!wait.woken(), "pre-existing user_pending must not release a wait ignoring UserInput");
        assert_eq!(hub.user_input(&thread), 0);
        hub.sync_pending(&thread, true);
        assert!(!wait.woken(), "subsequent user_input/sync_pending must not release a wait ignoring UserInput");

        // Deliverable notifications still release it even while user_pending is true.
        assert_eq!(hub.notification(&thread, Some("job-1")), 1);
        assert_eq!(wait.released().await, WakeReason::Notification(Some("job-1".into())));
        drop(wait);

        // Pre-queued notification is also taken when entering while user_pending is true.
        hub.register_queued(Arc::new(BothQueued { notif: Mutex::new(Some(Some("job-2".into()))) }));
        let pre = hub.begin_with_options(&thread, None, false);
        assert_eq!(pre.released().await, WakeReason::Notification(Some("job-2".into())));
    }

    /// A user-input watch ignores notification wakes, leaves a queued notification for the waits that take it, and never
    /// releases another wait as it starts.
    #[test]
    fn a_user_input_watch_ignores_notifications_and_takes_no_queued_wake() {
        let hub = WakeHub::new();
        let thread = ThreadId::from("t");
        let source = OneShotQueued::new(Some("job-1"));
        hub.register_queued(source.clone());
        let other = hub.begin_for_task(&thread, Some("job-1"));

        let watch = hub.watch_user_input(&thread);
        assert!(!watch.woken());
        assert!(source.has_notification(&thread), "the watch must not consume a queued notification");
        assert!(!other.woken(), "starting the watch must not release another wait");

        assert_eq!(hub.notification(&thread, Some("job-2")), 1, "only the ordinary wait counts as released");
        assert!(!watch.woken());
        assert_eq!(other.reason(), Some(WakeReason::Notification(Some("job-2".into()))));
    }

    #[tokio::test]
    async fn a_user_input_watch_is_released_by_user_input_pending_or_new() {
        let hub = WakeHub::new();
        let thread = ThreadId::from("t");
        let watch = hub.watch_user_input(&thread);
        assert_eq!(hub.user_input(&ThreadId::from("other")), 0);
        assert!(!watch.woken());
        assert_eq!(hub.user_input(&thread), 1);
        assert_eq!(watch.released().await, WakeReason::UserInput);
        drop(watch);
        assert_eq!(hub.active_waits(&thread), 0);

        // Input still undelivered when the watch starts releases it at once.
        let pending = hub.watch_user_input(&thread);
        assert_eq!(pending.reason(), Some(WakeReason::UserInput));
        hub.sync_pending(&thread, false);
        assert!(!hub.watch_user_input(&thread).woken());
    }
}
