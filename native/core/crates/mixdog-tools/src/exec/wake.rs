use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::Weak;

use mixdog_protocol::ThreadId;
use tokio::sync::Notify;

/// What the session's queue and record tell a tool of the notifications of a thread.
pub trait QueuedWake: Send + Sync {
    /// Whether `thread`'s queue still holds the notification of `execution_id`, not yet taken by a turn; `None` when this
    /// source cannot tell (the thread is not loaded here).
    fn queued(&self, _thread: &ThreadId, _execution_id: &str) -> Option<bool> {
        None
    }

    /// Whether `thread`'s stored conversation holds the result of `execution_id`, by its notification or by a read of it;
    /// `None` when this source cannot tell (the thread is not loaded here).
    fn delivered(&self, _thread: &ThreadId, _execution_id: &str) -> Option<bool> {
        None
    }

    /// Whether `thread` is a delegated agent's that runs no turn now; `false` when this source cannot tell.
    fn agent_left(&self, _thread: &ThreadId) -> bool {
        false
    }

    /// A generation of `thread` ended that the others of its set may have waited for.
    fn gathered(&self, _thread: &ThreadId) {}
}

/// The notices of the commands' ends, which leave out the output earlier results gave.
pub trait EndNotices: Send + Sync {
    /// What `thread`'s results gave may be in its conversation no longer.
    fn forget_given(&self, thread: &ThreadId);

    /// The notice of the end of `execution_id` with what the one sent leaves out; `None` when it leaves out nothing, or once taken.
    fn take_whole(&self, thread: &ThreadId, execution_id: &str) -> Option<String>;

    /// Whether `thread`'s conversation still holds what the notice of `execution_id` leaves out; `false` when that is not known.
    fn given_stands(&self, thread: &ThreadId, execution_id: &str) -> bool;

    /// The owner of `execution_id` has stored its end, or will never take it.
    fn end_stored(&self, _execution_id: &str) {}

    /// Whether `execution_id` is a command an earlier run of the app started, whose end its owner has yet to store.
    fn of_earlier_run(&self, _execution_id: &str) -> bool {
        false
    }

    /// Of a command of an earlier run ([`Self::of_earlier_run`]): when a run after that one, before this, was first at work, by
    /// which the command had ended; `None` when none is known.
    fn ended_before(&self, _execution_id: &str) -> Option<u64> {
        None
    }

    /// The owner of `execution_id` is not told its end, which came before `at`: it is long past it.
    fn end_passed(&self, _execution_id: &str, _at: u64) {}

    /// The app closes: what still runs is ended by that.
    fn app_closes(&self) {}
}

#[derive(Default)]
struct Waiter {
    released: Mutex<bool>,
    notify: Notify,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Waiter {
    fn release(&self) -> bool {
        let first = !std::mem::replace(&mut *lock(&self.released), true);
        if first {
            self.notify.notify_one();
        }
        first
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

/// The passive waits of the model's tools (a shell's foreground hold), which new user input alone ends early so the turn can
/// receive it at its next boundary. A background task's notification ends none: it is delivered once the tool returns, or each
/// end would send another held command to the background.
#[derive(Default)]
pub struct WakeHub {
    state: Mutex<WakeState>,
    queued: Mutex<Vec<Arc<dyn QueuedWake>>>,
    notices: Mutex<Option<Weak<dyn EndNotices>>>,
    /// Counts every user prompt of every thread, so a watcher of the counts learns of one as it is sent.
    prompted: tokio::sync::watch::Sender<u64>,
    gathering: Mutex<Gathering>,
}

/// The generations in the background that wake their session together: those one turn of a thread started. Kept in memory
/// only: the runs end with the process, so nothing of a set is waited for in the next.
#[derive(Default)]
struct Gathering {
    started: u64,
    /// By task id.
    members: HashMap<String, Gathered>,
}

struct Gathered {
    thread: ThreadId,
    turn: String,
    order: u64,
    /// Its end is still to reach the thread.
    open: bool,
}

impl Gathered {
    fn set_of(&self, other: &Self) -> bool {
        self.thread == other.thread && self.turn == other.turn
    }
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

    /// Registers a source that knows threads' queues and records (the sessions).
    pub fn register_queued(&self, source: Arc<dyn QueuedWake>) {
        lock(&self.queued).push(source);
    }

    /// Starts a wait of `thread` that new user input releases; undelivered user input releases it at once.
    pub fn watch_user_input(self: &Arc<Self>, thread: &ThreadId) -> WaitGuard {
        let waiter = Arc::new(Waiter::default());
        let user_pending = {
            let mut state = lock(&self.state);
            state.waiters.entry(thread.clone()).or_default().push(waiter.clone());
            state.user_pending.contains(thread)
        };
        if user_pending {
            waiter.release();
        }
        WaitGuard { hub: self.clone(), thread: thread.clone(), waiter }
    }

    /// New user input for `thread`: every active wait of it ends; returns how many did.
    pub fn user_input(&self, thread: &ThreadId) -> usize {
        let mut state = lock(&self.state);
        state.user_pending.insert(thread.clone());
        state.waiters.get(thread).into_iter().flatten().filter(|waiter| waiter.release()).count()
    }

    /// Whether a user message of this turn is still undelivered: a wait may not start while one is.
    pub fn user_pending(&self, thread: &ThreadId) -> bool {
        lock(&self.state).user_pending.contains(thread)
    }

    /// The first answer of the registered sources that is `Some(true)`, else `Some(false)` when one can tell.
    fn ask(&self, question: impl Fn(&dyn QueuedWake) -> Option<bool>) -> Option<bool> {
        let sources: Vec<Arc<dyn QueuedWake>> = lock(&self.queued).clone();
        let mut known = None;
        for source in sources {
            match question(&*source) {
                Some(true) => return Some(true),
                Some(false) => known = Some(false),
                None => {}
            }
        }
        known
    }

    /// Whether `thread`'s queue still holds the notification of `execution_id`, not yet taken by a turn: `Some(true)` when a
    /// source holds it, `Some(false)` when a source can tell it does not, `None` when no source can tell.
    pub fn notification_queued(&self, thread: &ThreadId, execution_id: &str) -> Option<bool> {
        self.ask(|source| source.queued(thread, execution_id))
    }

    /// Whether `thread`'s stored conversation holds the result of `execution_id` ([`QueuedWake::delivered`]); `None` when no
    /// source can tell.
    pub fn delivered(&self, thread: &ThreadId, execution_id: &str) -> Option<bool> {
        self.ask(|source| source.delivered(thread, execution_id))
    }

    /// Whether `thread` is a delegated agent's that has ended its turn, so nobody looks at what it left running.
    pub fn agent_left(&self, thread: &ThreadId) -> bool {
        let sources: Vec<Arc<dyn QueuedWake>> = lock(&self.queued).clone();
        sources.iter().any(|source| source.agent_left(thread))
    }

    /// Binds the runtime whose commands' ends are told in the threads.
    pub fn bind_notices(&self, notices: Weak<dyn EndNotices>) {
        *lock(&self.notices) = Some(notices);
    }

    fn notices(&self) -> Option<Arc<dyn EndNotices>> {
        lock(&self.notices).as_ref()?.upgrade()
    }

    /// [`EndNotices::forget_given`].
    pub fn forget_given(&self, thread: &ThreadId) {
        if let Some(notices) = self.notices() {
            notices.forget_given(thread);
        }
    }

    /// [`EndNotices::take_whole`].
    pub fn take_whole(&self, thread: &ThreadId, execution_id: &str) -> Option<String> {
        self.notices()?.take_whole(thread, execution_id)
    }

    /// [`EndNotices::given_stands`]; `false` with nobody to tell.
    pub fn given_stands(&self, thread: &ThreadId, execution_id: &str) -> bool {
        self.notices().is_some_and(|notices| notices.given_stands(thread, execution_id))
    }

    /// [`EndNotices::end_stored`].
    pub fn end_stored(&self, execution_id: &str) {
        if let Some(notices) = self.notices() {
            notices.end_stored(execution_id);
        }
    }

    /// [`EndNotices::of_earlier_run`]; `false` with nobody to tell.
    pub fn of_earlier_run(&self, execution_id: &str) -> bool {
        self.notices().is_some_and(|notices| notices.of_earlier_run(execution_id))
    }

    /// [`EndNotices::ended_before`]; `None` with nobody to tell.
    pub fn ended_before(&self, execution_id: &str) -> Option<u64> {
        self.notices()?.ended_before(execution_id)
    }

    /// [`EndNotices::end_passed`].
    pub fn end_passed(&self, execution_id: &str, at: u64) {
        if let Some(notices) = self.notices() {
            notices.end_passed(execution_id, at);
        }
    }

    /// [`EndNotices::app_closes`].
    pub fn app_closes(&self) {
        if let Some(notices) = self.notices() {
            notices.app_closes();
        }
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
        if user_pending {
            self.user_input(thread);
        } else {
            self.reset(thread);
        }
    }

    /// A run of the thread starts or ends: nothing carries over between turns.
    pub fn reset(&self, thread: &ThreadId) {
        lock(&self.state).user_pending.remove(thread);
    }

    pub fn active_waits(&self, thread: &ThreadId) -> usize {
        lock(&self.state).waiters.get(thread).map_or(0, Vec::len)
    }

    /// The place of a generation that starts now among those of its set.
    pub fn generation_order(&self) -> u64 {
        let mut gathering = lock(&self.gathering);
        gathering.started += 1;
        gathering.started
    }

    /// The background task `task_id` of `thread` is a generation of the turn `turn`.
    pub fn gather(&self, thread: &ThreadId, turn: &str, task_id: &str, order: u64) {
        let member = Gathered { thread: thread.clone(), turn: turn.to_owned(), order, open: true };
        lock(&self.gathering).members.insert(task_id.to_owned(), member);
    }

    /// Where `task_id` stands in the order its set was started; `None` once its whole set has ended.
    pub fn gathered_order(&self, task_id: &str) -> Option<u64> {
        lock(&self.gathering).members.get(task_id).map(|member| member.order)
    }

    /// Whether the end of `task_id` waits for another generation of its set before it wakes its thread.
    pub fn gather_waits(&self, task_id: &str) -> bool {
        let gathering = lock(&self.gathering);
        let Some(member) = gathering.members.get(task_id) else { return false };
        gathering.members.values().any(|other| other.open && other.set_of(member))
    }

    /// The end of `task_id` reached its thread, or never will: a set with none left open is forgotten.
    pub fn gather_closed(&self, task_id: &str) {
        let mut gathering = lock(&self.gathering);
        let Some(member) = gathering.members.get_mut(task_id) else { return };
        member.open = false;
        let (thread, turn) = (member.thread.clone(), member.turn.clone());
        let of_set = |other: &Gathered| other.thread == thread && other.turn == turn;
        if !gathering.members.values().any(|other| other.open && of_set(other)) {
            gathering.members.retain(|_, other| !of_set(other));
        }
    }

    /// [`Self::gather_closed`] by the table that ran it, which has nothing more to tell of it: the thread looks at what it
    /// held back.
    pub fn gather_over(&self, thread: &ThreadId, task_id: &str) {
        self.gather_closed(task_id);
        let sources: Vec<Arc<dyn QueuedWake>> = lock(&self.queued).clone();
        for source in sources {
            source.gathered(thread);
        }
    }
}

impl WaitGuard {
    /// Completes when user input releases the wait.
    pub async fn released(&self) {
        while !self.woken() {
            self.waiter.notify.notified().await;
        }
    }

    /// Whether user input released the wait.
    pub fn woken(&self) -> bool {
        *lock(&self.waiter.released)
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

    #[tokio::test]
    async fn user_input_releases_the_active_waits_of_its_thread() {
        let hub = WakeHub::new();
        let thread = ThreadId::from("t");
        let guard = hub.watch_user_input(&thread);
        assert_eq!(hub.active_waits(&thread), 1);
        assert_eq!(hub.user_input(&ThreadId::from("other")), 0);
        assert!(!guard.woken());
        assert_eq!(hub.user_input(&thread), 1);
        guard.released().await;
        assert!(guard.woken());
        drop(guard);
        assert_eq!(hub.active_waits(&thread), 0);
    }

    /// Undelivered user input holds every wait released until the session reports it delivered or the turn ends; then nothing
    /// is left that releases or refuses a wait.
    #[test]
    fn pending_input_lasts_until_the_session_delivers_it() {
        let hub = WakeHub::new();
        let thread = ThreadId::from("t");
        for over in [|hub: &WakeHub, thread: &ThreadId| hub.sync_pending(thread, false), |hub: &WakeHub, thread: &ThreadId| hub.reset(thread)] {
            hub.user_input(&thread);
            assert!(hub.user_pending(&thread));
            assert!(hub.watch_user_input(&thread).woken());
            over(&hub, &thread);
            assert!(!hub.user_pending(&thread));
            assert!(!hub.watch_user_input(&thread).woken());
        }
    }
}
