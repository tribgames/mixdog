//! What the shared statistics learn while the app works: whether they can be joined at all ([`offer`]), which built-in
//! extensions and connectors were used, noted only while the person takes part ([`listen`]), and how long the running tasks
//! have been at work ([`task_ms`]).

use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

static OFFERED: AtomicBool = AtomicBool::new(false);
static LISTENING: AtomicBool = AtomicBool::new(false);
static SEEN: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
static TASKS: Mutex<Vec<Task>> = Mutex::new(Vec::new());

/// A task under way, in ms of [`awake_ms`].
struct Task {
    turn: String,
    started: u64,
    /// The waits on the person that are over, and when the open one began.
    waited: u64,
    waiting: Option<u64>,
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

/// The task of `turn` begins.
pub fn task_started(turn: &str) {
    if offered() {
        TASKS.lock().unwrap_or_else(PoisonError::into_inner).push(Task { turn: turn.to_owned(), started: awake_ms(), waited: 0, waiting: None });
    }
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

pub fn task_ended(turn: &str) {
    if offered() {
        TASKS.lock().unwrap_or_else(PoisonError::into_inner).retain(|task| task.turn != turn);
    }
}

/// How long the task of `turn` has been at work, without its waits on the person and without the time this PC slept.
pub fn task_ms(turn: &str) -> Option<u64> {
    with_task(turn, |task| {
        let now = awake_ms();
        now - task.started - task.waited - task.waiting.map_or(0, |since| now - since)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_task_is_timed_without_its_waits_on_the_person() {
        let sleep = || std::thread::sleep(std::time::Duration::from_millis(60));
        task_started("before");
        assert_eq!(task_ms("before"), None, "nothing is offered");
        offer();
        task_started("a");
        task_waits("a", true);
        sleep();
        assert!(task_ms("a").unwrap() < 40);
        task_waits("a", false);
        assert!(task_ms("a").unwrap() < 40);
        sleep();
        assert!((40..5000).contains(&task_ms("a").unwrap()));
        task_ended("a");
        assert_eq!(task_ms("a"), None);
    }
}
