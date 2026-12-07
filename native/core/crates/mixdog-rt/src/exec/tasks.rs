//! Poll instrumentation (RL §13): a poll-time histogram per task name and class, the list of
//! polls that exceeded their class bound, and lock-free per-worker active-poll slots read from
//! outside the runtime during a stall.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::Weak;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::atomic::fence;
use std::time::Duration;
use std::time::Instant;

use arc_swap::ArcSwap;

use super::hist::HistSummary;
use super::hist::Histogram;
use crate::TaskClass;

/// Violations kept in full; further ones are only counted.
const VIOLATION_LOG_CAP: usize = 1024;

/// A runtime worker currently inside `Future::poll` for an instrumented task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActivePoll {
    /// Stable worker identifier assigned when this OS thread registered with the runtime.
    pub worker: usize,
    /// Per-worker monotonically increasing poll counter, uniquely identifying this poll on `worker`.
    pub poll_seq: u64,
    /// Instrumented task name passed to [`crate::spawn`].
    pub task: &'static str,
    /// Optional inner label naming what this poll is currently serving (e.g. a JSON-RPC method).
    pub label: Option<&'static str>,
    /// How long the current poll has been running.
    pub elapsed: Duration,
}

static NEXT_ACTIVE_TABLE_ID: AtomicU64 = AtomicU64::new(1);

struct ThreadSlot {
    table_id: u64,
    slot: Arc<WorkerSlot>,
    owner: Weak<ActivePollsInner>,
}

impl Drop for ThreadSlot {
    fn drop(&mut self) {
        self.slot.end();
        if let Some(owner) = self.owner.upgrade() {
            owner.slots.rcu(|current| current.iter().filter(|entry| !Arc::ptr_eq(entry, &self.slot)).cloned().collect::<Vec<_>>());
        }
    }
}

struct ThreadSlots {
    by_class: [Option<ThreadSlot>; 2],
    /// Class index of the poll currently executing on this thread, if any.
    active: Option<usize>,
    /// Current inner poll label on this thread, saved/restored across nested guards.
    label: Option<&'static str>,
}

impl ThreadSlots {
    const fn new() -> Self {
        Self { by_class: [None, None], active: None, label: None }
    }
}

thread_local! {
    /// Per-thread active-poll slots for `[TaskClass::Control, TaskClass::Work]`.
    /// Each slot is registered once on first poll and removed when the OS thread exits.
    static WORKER_SLOTS: RefCell<ThreadSlots> = const { RefCell::new(ThreadSlots::new()) };
}

fn class_index(class: TaskClass) -> usize {
    match class {
        TaskClass::Control => 0,
        TaskClass::Work => 1,
    }
}

/// Sets the active poll label on the calling thread, returning the previous label to restore.
#[inline]
pub(crate) fn set_poll_label(label: &'static str) -> Option<&'static str> {
    WORKER_SLOTS
        .try_with(|cell| {
            let mut state = cell.borrow_mut();
            let prev = state.label.replace(label);
            if let Some(ci) = state.active
                && let Some(reg) = state.by_class[ci].as_ref()
            {
                reg.slot.set_label(Some(label));
            }
            prev
        })
        .unwrap_or(None)
}

/// Restores the active poll label on the calling thread after a [`crate::PollLabelGuard`] drops.
#[inline]
pub(crate) fn restore_poll_label(prev: Option<&'static str>) {
    let _ = WORKER_SLOTS.try_with(|cell| {
        let mut state = cell.borrow_mut();
        state.label = prev;
        if let Some(ci) = state.active
            && let Some(reg) = state.by_class[ci].as_ref()
        {
            reg.slot.set_label(prev);
        }
    });
}

/// One worker's lock-free publication slot, written only by its owning worker thread and read
/// concurrently by the stall monitor OS thread via a seqlock over atomics.
struct WorkerSlot {
    id: usize,
    /// Even = stable; odd = writer updating.
    seq: AtomicU64,
    /// Monotonically incremented on each `begin`, unchanged by `set_label`.
    poll_seq: AtomicU64,
    /// Microseconds since [`ActivePollsInner::origin`] plus one; `0` = idle.
    started_us: AtomicU64,
    name_ptr: AtomicUsize,
    name_len: AtomicUsize,
    /// `0` = no inner label.
    label_ptr: AtomicUsize,
    label_len: AtomicUsize,
}

impl WorkerSlot {
    fn new(id: usize) -> Self {
        Self {
            id,
            seq: AtomicU64::new(0),
            poll_seq: AtomicU64::new(0),
            started_us: AtomicU64::new(0),
            name_ptr: AtomicUsize::new(0),
            name_len: AtomicUsize::new(0),
            label_ptr: AtomicUsize::new(0),
            label_len: AtomicUsize::new(0),
        }
    }

    #[inline]
    fn begin(&self, task: &'static str, started_us: u64) {
        let s = self.seq.load(Relaxed);
        self.seq.store(s.wrapping_add(1), Relaxed);
        fence(Ordering::Release);
        let next_poll = self.poll_seq.load(Relaxed).wrapping_add(1);
        self.poll_seq.store(next_poll, Relaxed);
        self.name_ptr.store(task.as_ptr() as usize, Relaxed);
        self.name_len.store(task.len(), Relaxed);
        self.label_ptr.store(0, Relaxed);
        self.label_len.store(0, Relaxed);
        self.started_us.store(started_us, Relaxed);
        self.seq.store(s.wrapping_add(2), Ordering::Release);
    }

    #[inline]
    fn set_label(&self, label: Option<&'static str>) {
        let s = self.seq.load(Relaxed);
        self.seq.store(s.wrapping_add(1), Relaxed);
        fence(Ordering::Release);
        match label {
            Some(label) => {
                self.label_ptr.store(label.as_ptr() as usize, Relaxed);
                self.label_len.store(label.len(), Relaxed);
            }
            None => {
                self.label_ptr.store(0, Relaxed);
                self.label_len.store(0, Relaxed);
            }
        }
        self.seq.store(s.wrapping_add(2), Ordering::Release);
    }

    #[inline]
    fn end(&self) {
        let s = self.seq.load(Relaxed);
        self.seq.store(s.wrapping_add(1), Relaxed);
        fence(Ordering::Release);
        self.started_us.store(0, Relaxed);
        self.label_ptr.store(0, Relaxed);
        self.label_len.store(0, Relaxed);
        self.seq.store(s.wrapping_add(2), Ordering::Release);
    }

    fn read(&self, now_us: u64) -> Option<(u64, &'static str, Option<&'static str>, Duration)> {
        for _ in 0..8 {
            let s1 = self.seq.load(Ordering::Acquire);
            if s1 & 1 != 0 {
                std::hint::spin_loop();
                continue;
            }
            let started = self.started_us.load(Relaxed);
            let poll_seq = self.poll_seq.load(Relaxed);
            let ptr = self.name_ptr.load(Relaxed);
            let len = self.name_len.load(Relaxed);
            let label_ptr = self.label_ptr.load(Relaxed);
            let label_len = self.label_len.load(Relaxed);
            fence(Ordering::Acquire);
            let s2 = self.seq.load(Relaxed);
            if s1 != s2 {
                std::hint::spin_loop();
                continue;
            }
            if started == 0 {
                return None;
            }
            // SAFETY: `s1 == s2` (even) with Acquire synchronization proves `(ptr, len)` and any
            // non-zero `(label_ptr, label_len)` each came from one `&'static str` published by
            // `begin` / `set_label`; static string bytes live for `'static` and are valid UTF-8.
            let task = unsafe {
                let bytes = std::slice::from_raw_parts(ptr as *const u8, len);
                std::str::from_utf8_unchecked(bytes)
            };
            let label = (label_ptr != 0).then(|| unsafe {
                let bytes = std::slice::from_raw_parts(label_ptr as *const u8, label_len);
                std::str::from_utf8_unchecked(bytes)
            });
            return Some((poll_seq, task, label, Duration::from_micros(now_us.saturating_sub(started - 1))));
        }
        None
    }
}

struct ActivePollsInner {
    id: u64,
    origin: Instant,
    next_worker: AtomicUsize,
    slots: ArcSwap<Vec<Arc<WorkerSlot>>>,
}

pub(crate) struct ActivePolls {
    inner: Arc<ActivePollsInner>,
}

impl ActivePolls {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new(ActivePollsInner {
                id: NEXT_ACTIVE_TABLE_ID.fetch_add(1, Relaxed),
                origin: Instant::now(),
                next_worker: AtomicUsize::new(0),
                slots: ArcSwap::from_pointee(Vec::new()),
            }),
        }
    }

    #[inline]
    fn now_us(&self) -> u64 {
        u64::try_from(self.inner.origin.elapsed().as_micros()).unwrap_or(u64::MAX - 1)
    }

    fn register(&self) -> ThreadSlot {
        let worker = self.inner.next_worker.fetch_add(1, Relaxed);
        let slot = Arc::new(WorkerSlot::new(worker));
        self.inner.slots.rcu(|current| {
            let mut next = Vec::clone(current);
            next.push(Arc::clone(&slot));
            next
        });
        ThreadSlot { table_id: self.inner.id, slot, owner: Arc::downgrade(&self.inner) }
    }

    #[inline]
    pub(crate) fn begin(&self, task: &'static str, class: TaskClass) -> bool {
        let ci = class_index(class);
        let started_us = self.now_us() + 1;
        WORKER_SLOTS
            .try_with(|cell| {
                let mut state = cell.borrow_mut();
                if state.by_class[ci].as_ref().is_none_or(|reg| reg.table_id != self.inner.id) {
                    let registered = self.register();
                    state.by_class[ci] = Some(registered);
                }
                let Some(reg) = state.by_class[ci].as_ref() else {
                    return false;
                };
                reg.slot.begin(task, started_us);
                state.active = Some(ci);
                state.label = None;
                true
            })
            .unwrap_or(false)
    }

    #[inline]
    pub(crate) fn end(&self, class: TaskClass) {
        let ci = class_index(class);
        let _ = WORKER_SLOTS.try_with(|cell| {
            let mut state = cell.borrow_mut();
            if let Some(reg) = state.by_class[ci].as_ref()
                && reg.table_id == self.inner.id
            {
                reg.slot.end();
            }
            if state.active == Some(ci) {
                state.active = None;
                state.label = None;
            }
        });
    }

    pub(crate) fn snapshot(&self) -> Vec<ActivePoll> {
        let now_us = self.now_us();
        let slots = self.inner.slots.load();
        let mut active: Vec<ActivePoll> = slots
            .iter()
            .filter_map(|slot| slot.read(now_us).map(|(poll_seq, task, label, elapsed)| ActivePoll { worker: slot.id, poll_seq, task, label, elapsed }))
            .collect();
        active.sort_by(|a, b| b.elapsed.cmp(&a.elapsed).then(a.worker.cmp(&b.worker)));
        active
    }
}

type TaskKey = (&'static str, TaskClass);

struct TaskStats {
    poll: Histogram,
    over_bound: AtomicU64,
}

/// One poll that ran longer than its class bound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PollViolation {
    pub task: &'static str,
    pub class: TaskClass,
    pub elapsed: Duration,
}

/// Poll statistics of one task name.
#[derive(Clone, Copy, Debug)]
pub struct TaskSnapshot {
    pub task: &'static str,
    pub class: TaskClass,
    pub poll: HistSummary,
    /// Polls longer than `class.poll_bound()`.
    pub over_bound: u64,
}

pub(crate) struct TaskRegistry {
    // Read on every poll without a lock; replaced copy-on-write the first time a task name
    // appears.
    tasks: ArcSwap<HashMap<TaskKey, Arc<TaskStats>>>,
    violations: Mutex<Vec<PollViolation>>,
    violation_total: AtomicU64,
}

impl TaskRegistry {
    pub(crate) fn new() -> Self {
        Self { tasks: ArcSwap::from_pointee(HashMap::new()), violations: Mutex::new(Vec::new()), violation_total: AtomicU64::new(0) }
    }

    pub(crate) fn observe(&self, task: &'static str, class: TaskClass, elapsed: Duration) {
        let key = (task, class);
        let known = self.tasks.load();
        match known.get(&key) {
            Some(stats) => Self::record(stats, elapsed, task, class, self),
            None => {
                drop(known);
                self.tasks.rcu(|current| {
                    let mut next = HashMap::clone(current);
                    next.entry(key).or_insert_with(|| Arc::new(TaskStats { poll: Histogram::new(), over_bound: AtomicU64::new(0) }));
                    next
                });
                if let Some(stats) = self.tasks.load().get(&key) {
                    Self::record(stats, elapsed, task, class, self);
                }
            }
        }
    }

    fn record(stats: &TaskStats, elapsed: Duration, task: &'static str, class: TaskClass, registry: &TaskRegistry) {
        stats.poll.record(elapsed);
        if elapsed > class.poll_bound() {
            stats.over_bound.fetch_add(1, Relaxed);
            registry.violation_total.fetch_add(1, Relaxed);
            let mut log = registry.violations.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            if log.len() < VIOLATION_LOG_CAP {
                log.push(PollViolation { task, class, elapsed });
            }
        }
    }

    pub(crate) fn snapshot(&self) -> Vec<TaskSnapshot> {
        let mut out: Vec<TaskSnapshot> = self
            .tasks
            .load()
            .iter()
            .map(|((task, class), stats)| TaskSnapshot { task, class: *class, poll: stats.poll.summary(), over_bound: stats.over_bound.load(Relaxed) })
            .collect();
        out.sort_by_key(|t| (t.task, t.class as u8));
        out
    }

    pub(crate) fn violations(&self) -> (Vec<PollViolation>, u64) {
        let log = self.violations.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        (log.clone(), self.violation_total.load(Relaxed))
    }
}

#[cfg(test)]
mod active_poll_tests {
    use std::future::Future;
    use std::sync::mpsc;

    use super::*;

    #[test]
    fn active_poll_slot_publishes_elapsed_and_clears_lock_free() {
        let polls = Arc::new(ActivePolls::new());
        assert!(polls.snapshot().is_empty());

        assert!(polls.begin("rt-c-alpha", TaskClass::Control));
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let polls_bg = Arc::clone(&polls);
        let bg = std::thread::spawn(move || {
            assert!(polls_bg.begin("rt-c-beta", TaskClass::Control));
            entered_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            polls_bg.end(TaskClass::Control);
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();

        let snap = polls.snapshot();
        assert_eq!(snap.len(), 2);
        let tasks: Vec<&str> = snap.iter().map(|entry| entry.task).collect();
        assert!(tasks.contains(&"rt-c-alpha"), "{snap:?}");
        assert!(tasks.contains(&"rt-c-beta"), "{snap:?}");
        assert_ne!(snap[0].worker, snap[1].worker);

        release_tx.send(()).unwrap();
        bg.join().unwrap();
        let after_bg = polls.snapshot();
        assert_eq!(after_bg.len(), 1);
        assert_eq!(after_bg[0].task, "rt-c-alpha");

        polls.end(TaskClass::Control);
        assert!(polls.snapshot().is_empty());
    }

    #[test]
    fn exited_threads_unregister_their_slots_and_replacements_still_publish() {
        let polls = Arc::new(ActivePolls::new());
        for _ in 0..6 {
            let polls_bg = Arc::clone(&polls);
            std::thread::spawn(move || {
                assert!(polls_bg.begin("short-lived", TaskClass::Control));
                polls_bg.end(TaskClass::Control);
            })
            .join()
            .unwrap();
        }
        assert!(polls.inner.slots.load().is_empty(), "exited threads must release their slots");

        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let polls_bg = Arc::clone(&polls);
        let replacement = std::thread::spawn(move || {
            assert!(polls_bg.begin("replacement-worker", TaskClass::Control));
            entered_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            polls_bg.end(TaskClass::Control);
        });
        entered_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let snap = polls.snapshot();
        assert_eq!(snap.len(), 1);
        assert_eq!(snap[0].task, "replacement-worker");
        release_tx.send(()).unwrap();
        replacement.join().unwrap();
        assert!(polls.inner.slots.load().is_empty());
    }

    #[test]
    fn poll_label_and_labeled_future_publish_and_restore_lock_free() {
        // Calling `poll_label` outside an active poll is a safe no-op.
        {
            let _outside = crate::poll_label("outside/call");
        }

        let polls = Arc::new(ActivePolls::new());
        assert!(polls.begin("server.connection", TaskClass::Control));
        let first_seq = polls.snapshot()[0].poll_seq;
        assert!(first_seq > 0);
        assert_eq!(polls.snapshot()[0].label, None);

        {
            let _outer = crate::poll_label("app/subscribe");
            let snap = polls.snapshot();
            assert_eq!(snap[0].label, Some("app/subscribe"));
            assert_eq!(snap[0].poll_seq, first_seq, "label changes keep the same poll identity");
            {
                let _inner = crate::poll_label("initialize");
                assert_eq!(polls.snapshot()[0].label, Some("initialize"));
            }
            assert_eq!(polls.snapshot()[0].label, Some("app/subscribe"));
        }
        assert_eq!(polls.snapshot()[0].label, None);

        // `label_future` publishes its label only during `Future::poll`.
        let polls_check = Arc::clone(&polls);
        let mut fut = Box::pin(crate::label_future("thread/resume", async move {
            let snap = polls_check.snapshot();
            assert_eq!(snap.len(), 1);
            assert_eq!((snap[0].task, snap[0].label, snap[0].poll_seq), ("server.connection", Some("thread/resume"), first_seq));
        }));
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        assert!(fut.as_mut().poll(&mut cx).is_ready());
        assert_eq!(polls.snapshot()[0].label, None);

        polls.end(TaskClass::Control);
        assert!(polls.snapshot().is_empty());

        assert!(polls.begin("server.connection", TaskClass::Control));
        let second_seq = polls.snapshot()[0].poll_seq;
        assert_ne!(second_seq, first_seq, "a new poll on the same worker gets a new poll_seq");
        polls.end(TaskClass::Control);
        assert!(polls.snapshot().is_empty());
    }
}
