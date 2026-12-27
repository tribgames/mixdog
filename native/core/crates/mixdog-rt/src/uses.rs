//! What the shared statistics learn while the app works: whether they can be joined at all ([`offer`]), which built-in
//! extensions and connectors were used, noted only while the person takes part ([`listen`]), and how long the running tasks
//! have been at work ([`task`]).

use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

static OFFERED: AtomicBool = AtomicBool::new(false);
static LISTENING: AtomicBool = AtomicBool::new(false);
static SEEN: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
static TASKS: Mutex<Vec<Task>> = Mutex::new(Vec::new());
static ENDED: Mutex<Vec<Ended>> = Mutex::new(Vec::new());
static STARTED: tokio::sync::Notify = tokio::sync::Notify::const_new();
static ENDS: AtomicU64 = AtomicU64::new(0);

/// A task under way, in ms of [`awake_ms`].
struct Task {
    turn: String,
    /// The change record of the turn is kept under it.
    checkpoint: String,
    started: u64,
    /// The waits on the person that are over, and when the open one began.
    waited: u64,
    waiting: Option<u64>,
}

/// A task that came to its end by itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ended {
    pub turn: String,
    /// Epoch ms.
    pub at: i64,
    /// As [`task`] counts it.
    pub ms: u64,
}

/// The built-in tools that belong to an extension.
const TOOLS: [(&str, &str); 10] = [
    ("worktree", "git"),
    ("memory", "memory"),
    ("recall", "memory"),
    ("browser", "browser"),
    ("browser_devtools", "browser"),
    ("computer", "computer"),
    ("office", "office"),
    ("media", "media"),
    ("tidy", "tidy"),
    ("visualize", "visualize"),
];

/// The statistics can be joined in this process; without this no send is even described for them.
pub fn offer() {
    OFFERED.store(true, Ordering::Relaxed);
}

pub fn offered() -> bool {
    OFFERED.load(Ordering::Relaxed)
}

/// Whether uses are noted from here on; what was noted goes when they are not.
pub fn listen(on: bool) {
    if LISTENING.swap(on, Ordering::Relaxed) && !on {
        take();
        take_ended();
    }
}

/// The extension or connector `id` of the built-in catalogue was used.
pub fn note(id: &'static str) {
    if !LISTENING.load(Ordering::Relaxed) {
        return;
    }
    let mut seen = SEEN.lock().unwrap_or_else(PoisonError::into_inner);
    if !seen.contains(&id) {
        seen.push(id);
    }
}

/// The tool `name` runs.
pub(crate) fn note_tool(name: &str) {
    if LISTENING.load(Ordering::Relaxed)
        && let Some((_, extension)) = TOOLS.iter().find(|(tool, _)| *tool == name)
    {
        note(extension);
    }
}

/// What was used since the last call.
pub fn take() -> Vec<&'static str> {
    std::mem::take(&mut SEEN.lock().unwrap_or_else(PoisonError::into_inner))
}

/// The tasks that ended since the last call.
pub fn take_ended() -> Vec<Ended> {
    std::mem::take(&mut ENDED.lock().unwrap_or_else(PoisonError::into_inner))
}

/// The time this PC was awake, from some start.
fn awake_ms() -> u64 {
    #[cfg(windows)]
    {
        let mut hundred_ns = 0;
        // SAFETY: the call writes one number to a live local.
        unsafe { windows_sys::Win32::System::WindowsProgramming::QueryUnbiasedInterruptTime(&raw mut hundred_ns) };
        hundred_ns / 10_000
    }
    // The clock behind `Instant` stands still in sleep on Linux and macOS, and only there.
    #[cfg(not(windows))]
    {
        static START: std::sync::LazyLock<std::time::Instant> = std::sync::LazyLock::new(std::time::Instant::now);
        u64::try_from(START.elapsed().as_millis()).unwrap_or(u64::MAX)
    }
}

fn with_task<T>(turn: &str, change: impl FnOnce(&mut Task) -> T) -> Option<T> {
    if !offered() {
        return None;
    }
    TASKS.lock().unwrap_or_else(PoisonError::into_inner).iter_mut().find(|task| task.turn == turn).map(change)
}

pub fn task_started(turn: &str, checkpoint: &str) {
    if offered() {
        let task = Task { turn: turn.to_owned(), checkpoint: checkpoint.to_owned(), started: awake_ms(), waited: 0, waiting: None };
        TASKS.lock().unwrap_or_else(PoisonError::into_inner).push(task);
        STARTED.notify_waiters();
    }
}

/// Resolves when a task starts after this call.
pub fn next_start() -> impl Future<Output = ()> {
    STARTED.notified()
}

/// How many tasks ended in this process, however they did.
pub fn ends() -> u64 {
    ENDS.load(Ordering::Relaxed)
}

/// Whether the task of `turn` waits on the person from here on.
pub fn task_waits(turn: &str, waits: bool) {
    with_task(turn, |task| {
        let now = awake_ms();
        if waits {
            task.waiting.get_or_insert(now);
        } else {
            task.waited += task.waiting.take().map_or(0, |since| now - since);
        }
    });
}

/// The task of `turn` is over at `at` (epoch ms); `by_itself`, not stopped or failed.
pub fn task_ended(turn: &str, at: i64, by_itself: bool) {
    if offered() {
        if by_itself
            && LISTENING.load(Ordering::Relaxed)
            && let Some((_, ms)) = task(turn)
        {
            ENDED.lock().unwrap_or_else(PoisonError::into_inner).push(Ended { turn: turn.to_owned(), at, ms });
        }
        TASKS.lock().unwrap_or_else(PoisonError::into_inner).retain(|task| task.turn != turn);
        ENDS.fetch_add(1, Ordering::Relaxed);
    }
}

/// The checkpoint of the task of `turn`, and how long it has been at work, without its waits on the person and without the
/// time this PC slept.
pub fn task(turn: &str) -> Option<(String, u64)> {
    with_task(turn, |task| {
        let now = awake_ms();
        (task.checkpoint.clone(), now - task.started - task.waited - task.waiting.map_or(0, |since| now - since))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_is_timed_without_its_waits_on_the_person() {
        let ms = |turn: &str| task(turn).map(|(_, ms)| ms);
        let sleep = || std::thread::sleep(std::time::Duration::from_millis(60));
        task_started("before", "");
        assert_eq!(ms("before"), None, "nothing is offered");
        offer();
        task_started("a", "checkpoint");
        task_waits("a", true);
        sleep();
        assert!(ms("a").unwrap() < 40);
        task_waits("a", false);
        assert!(ms("a").unwrap() < 40);
        sleep();
        assert_eq!(task("a").unwrap().0, "checkpoint");
        assert!((40..5000).contains(&ms("a").unwrap()));
        task_ended("a", 1, true);
        assert_eq!((task("a"), take_ended()), (None, Vec::new()), "nobody takes part");

        listen(true);
        for (turn, by_itself) in [("done", true), ("stopped", false)] {
            task_started(turn, "");
            task_ended(turn, 7, by_itself);
        }
        let ended = take_ended();
        assert_eq!(ended.iter().map(|end| (end.turn.as_str(), end.at)).collect::<Vec<_>>(), [("done", 7)]);
    }
}
